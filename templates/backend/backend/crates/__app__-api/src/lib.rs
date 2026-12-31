{% if context.platform %}mod platform;
pub use platform::*;
{% if context.auth_enabled %}mod organizations;
pub use organizations::*;
{% endif %}
{% endif %}{% if context.auth_enabled %}pub mod access;
mod account_scope;
mod activity;
mod credentials;
mod export;
mod pending_actions;
mod selectable;
pub use account_scope::{AccountScopeError, AccountScopes, account_layers};
pub use activity::{ActivityApi, ExportedActivity, ExportedVia, MAX_EXPORTED_ACTIVITY};
pub use credentials::CredentialApi;
pub use export::EXPORT_CATEGORIES;
pub use pending_actions::PendingActionApi;

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{FromRef, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use baukit_audit::{ActivityLog, NoAuditEvents, TransactionalAuditEvents};
use baukit_auth::{
    ApiTokenStore, AuthState, HasAuthState, Principal, ProviderVerifier,
    access::{AccessTable, Caller, enforce_access},
    chosen_objects::SelectableObjects,
    client_grant::{ClientGrantStore, GrantOwner},
    establish_principal,
    pending_action::{ApprovalRequired, PendingActionStore},
};
{% else %}use std::collections::BTreeMap;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
{% endif %}use baukit_config::{Environment, HttpConfig};
{% if context.auth_enabled %}use baukit_data_subject::activity::{ActivityLabels, ActivityOpenApi, activity_routes};
use baukit_data_subject::consent::{ConsentOpenApi, ConsentService, ConsentStore, consent_routes};
use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureService, IdentityAccountDeleter, ProductErasure,
};
{% endif %}
{% if context.auth_enabled %}use baukit_http::IdempotencyKeyRule;
{% endif %}use baukit_http::{
    ApiError, ApiJson, ApiPath, ApiQuery, ErrorBody, ErrorEnvelope, HttpOptions, HttpOptionsError,
    JsonRejectionCodes, refuse_nul,
};
{% if context.auth_enabled %}use baukit_openapi::idempotency_key_parameter;
{% endif %}use baukit_openapi::{ErrorResponseRules, OpenApiMetadata, OperationCondition as When};
use baukit_sync::horizon::{HORIZON_REVISION_DETAIL, RESYNC_REQUIRED_CODE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
{% if context.auth_enabled %}use utoipa::openapi::path::{Parameter, ParameterIn};
{% endif %}use utoipa::{
    IntoParams, OpenApi, ToSchema,
    openapi::{ObjectBuilder, Type},
};
use uuid::Uuid;

use {{ context.app_crate }}_domain::{
    DEFAULT_PULL_LIMIT, DomainError, Item, ItemChange, ItemPull, ItemPullPage, MAX_PULL_LIMIT,
    SyncCursor,
    limits::{LimitError, limits_policy},
    pull_limit,
};
use {{ context.app_crate }}_ports::Clock;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_ports::SecretRng;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::ServiceError;
{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
{% if not context.auth_enabled %}/// Owner of every item while the product has no authentication; enabling auth scopes items to the principal.
pub const LOCAL_OWNER: &str = "local";

{% endif %}/// The adapters the API runs on. The composition root implements it on a marker type and
/// names the state with a type alias, so handlers take one type parameter.
pub trait ApiPorts: Send + Sync + 'static {
    type Items: ItemRepository;
    type Clock: Clock;
    type SecretRng: SecretRng + 'static;
{% if context.auth_enabled %}    /// It is also the owner of the credentials and of the activity feed.
    type Users: UserRepository + GrantOwner;
    type IdentityDeleter: IdentityAccountDeleter + Clone;
    type ProductErasure: ProductErasure;
    type AuditEvents: TransactionalAuditEvents + Clone + 'static;
    type Consent: ConsentStore + Clone + 'static;
    type ApiTokens: ApiTokenStore;
    type ClientGrants: ClientGrantStore;
    type SelectableObjects: SelectableObjects;
    type PendingActions: PendingActionStore;
    type Activity: ActivityLog + Clone + 'static;
    type ActivityLabels: ActivityLabels + Clone + 'static;
{% endif %}}

/// The item service over the ports' repository, clock and secret generator.
pub type ApiItemService<P> =
    ItemService<<P as ApiPorts>::Items, <P as ApiPorts>::Clock, <P as ApiPorts>::SecretRng>;

pub struct ApiState<P: ApiPorts> {
    pub items: ApiItemService<P>,
{% if context.auth_enabled %}    pub users: UserService<P::Users>,
    pub auth: AuthState<ProviderVerifier>,
    pub erasure: ErasureApi<P::IdentityDeleter, P::ProductErasure, P::AuditEvents>,
    pub consent: ConsentService<P::Consent>,
    pub credentials: CredentialApi<P::ApiTokens, P::ClientGrants, P::SelectableObjects>,
    pub pending_actions: PendingActionApi<P::PendingActions>,
    pub activity: ActivityApi<P::Activity, P::ActivityLabels>,
{% endif %}}

impl<P: ApiPorts> Clone for ApiState<P> {
    fn clone(&self) -> Self {
        Self {
            items: self.items.clone(),
{% if context.auth_enabled %}            users: self.users.clone(),
            auth: self.auth.clone(),
            erasure: self.erasure.clone(),
            consent: self.consent.clone(),
            credentials: self.credentials.clone(),
            pending_actions: self.pending_actions.clone(),
            activity: self.activity.clone(),
{% endif %}        }
    }
}

{% if context.auth_enabled %}pub struct ErasureApi<D, E, A = NoAuditEvents> {
    pub service: ErasureService<D, A>,
    pub product: Arc<E>,
}

impl<D: Clone, E, A: Clone> Clone for ErasureApi<D, E, A> {
    fn clone(&self) -> Self {
        Self {
            service: self.service.clone(),
            product: Arc::clone(&self.product),
        }
    }
}

impl<P: ApiPorts> FromRef<ApiState<P>> for ConsentService<P::Consent> {
    fn from_ref(state: &ApiState<P>) -> Self {
        state.consent.clone()
    }
}

impl<P: ApiPorts> HasAuthState for ApiState<P> {
    type Verifier = ProviderVerifier;

    fn auth_state(&self) -> &AuthState<ProviderVerifier> {
        &self.auth
    }
}

/// The routes behind sign-in and their access rules, without rate limits and stored grants. The
/// binary serves `compose_api`.
pub fn router<P: ApiPorts>(
    state: ApiState<P>,
    access: AccessTable,
    config: &HttpConfig,
    environment: Environment,
) -> Result<Router, HttpOptionsError> {
    let auth = state.auth.clone();
    let router = routes(state)
        .route_layer(middleware::from_fn_with_state(access, enforce_access))
        .layer(middleware::from_fn_with_state(auth, establish_principal));
    finalize_api(router, config, environment)
}
{% else %}pub fn router<P: ApiPorts>(
    state: ApiState<P>,
    config: &HttpConfig,
    environment: Environment,
) -> Result<Router, HttpOptionsError> {
    finalize_api(routes(state), config, environment)
}
{% endif %}
/// The product routes. `refuse_nul` sits here, inside the rate limiter, so a router merged outside
/// `routes` adds the layer itself.
pub fn routes<P: ApiPorts>(state: ApiState<P>) -> Router {
    let protected = Router::new()
        .route("/items", get(list_items::<P>).post(create_item::<P>))
        .route(
            "/items/{id}",
            get(get_item::<P>)
                .put(update_item::<P>)
                .delete(delete_item::<P>),
        )
        .route("/sync/items", get(pull_items::<P>));
{% if context.auth_enabled %}    let protected = protected
        .route("/me", get(current_user::<P>))
        .route("/me/export", get(export::export_current_user::<P>))
        .merge(consent_routes::<ApiState<P>, P::Consent>())
        .merge(credentials::credential_routes::<P>())
        .merge(selectable::selectable_routes::<P>())
        .merge(pending_actions::pending_action_routes::<P>())
        .merge(activity_routes::<
            ApiState<P>,
            P::Activity,
            P::ActivityLabels,
            P::Users,
        >());
    let protected = account_layers(protected, &state);
    let reconciliation = Router::new()
        .route("/me", delete(erase_current_user::<P>))
        .route("/me/erasures/{operationId}", get(erasure_status::<P>));
    protected
        .merge(reconciliation)
        .layer(refuse_nul())
        .with_state(state)
{% else %}    protected.layer(refuse_nul()).with_state(state)
{% endif %}}

/// Applies the Baukit HTTP layers last, so CORS, request IDs, and the cache
/// policy also cover responses from authentication and rate-limit layers.
pub fn finalize_api(
    router: Router,
    config: &HttpConfig,
    environment: Environment,
) -> Result<Router, HttpOptionsError> {
    Ok(finalize_with_options(
        router,
        http_options(config, environment)?,
    ))
}

/// The HTTP options `finalize_api` applies, for callers that adjust them first.
///
/// `environment` decides whether non-loopback `http://` CORS origins are allowed.
pub fn http_options(
    config: &HttpConfig,
    environment: Environment,
) -> Result<HttpOptions, HttpOptionsError> {
    Ok(HttpOptions::from_config_in(config, environment)?{% if context.mcp %}
        .with_additional_allowed_headers(baukit_mcp::ALLOWED_HEADERS)?
        .with_additional_exposed_headers(["www-authenticate"])?{% endif %}
        .with_json_rejection_codes(JsonRejectionCodes::default()))
}

pub fn finalize_with_options(router: Router, options: HttpOptions) -> Router {
    baukit_http::finalize(router, options)
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemDto {
    pub id: Uuid,
    pub name: String,
}

impl From<Item> for ItemDto {
    fn from(item: Item) -> Self {
        Self {
            id: item.id,
            name: item.name,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveItemRequest {
    #[schema(schema_with = item_name_schema)]
    pub name: String,
}

const NOT_BLANK_AND_NO_NUL: &str = r"^[^\u0000]*[^\s\u0000\u0085][^\u0000]*$";

fn item_name_schema() -> ObjectBuilder {
    let max_characters = limits_policy().map(|policy| policy.text.max_characters);
    ObjectBuilder::new()
        .schema_type(Type::String)
        .min_length(Some(1))
        .max_length(max_characters.ok())
        .pattern(Some(NOT_BLANK_AND_NO_NUL))
}

fn pull_limit_schema() -> ObjectBuilder {
    ObjectBuilder::new()
        .schema_type(Type::Integer)
        .description(Some("Page size."))
        .minimum(Some(1))
        .maximum(Some(MAX_PULL_LIMIT.get()))
        .default(Some(DEFAULT_PULL_LIMIT.get().into()))
}

#[derive(Clone, Copy, Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct PullItemsQuery {
    /// Revision of the last change the client applied; 0 pulls everything.
    #[serde(default)]
    #[param(minimum = 0)]
    pub after_revision: i64,
    /// Id of the last change the client applied. Omitted, the pull skips every change of `afterRevision`.
    pub after_id: Option<Uuid>,
    /// The `horizonRevision` the previous page returned, while a resync pass is running.
    pub horizon_revision: Option<i64>,
    #[param(schema_with = pull_limit_schema)]
    pub limit: Option<usize>,
    /// Random id the device keeps for its install; each device of an account sends its own, because the cursor belongs to one device.
    pub device_id: Option<Uuid>,
}

/// An item's state at `revision`. A deleted item has `deleted: true` and no name.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemChangeDto {
    pub id: Uuid,
    pub revision: i64,
    pub deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl From<ItemChange> for ItemChangeDto {
    fn from(change: ItemChange) -> Self {
        Self {
            id: change.id,
            revision: change.revision,
            deleted: change.name.is_none(),
            name: change.name,
        }
    }
}

/// One page of item changes. Send `nextRevision`, `nextId` and `horizonRevision` back with the
/// next pull; `more` is false once the client has caught up.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemPullPageDto {
    pub changes: Vec<ItemChangeDto>,
    pub next_revision: i64,
    pub next_id: Uuid,
    pub more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub horizon_revision: Option<i64>,
}

impl From<ItemPullPage> for ItemPullPageDto {
    fn from(page: ItemPullPage) -> Self {
        Self {
            changes: page.changes.into_iter().map(Into::into).collect(),
            next_revision: page.next.revision,
            next_id: page.next.id,
            more: page.more,
            horizon_revision: page.horizon_revision,
        }
    }
}

impl PullItemsQuery {
    fn pull(self) -> Result<ItemPull, ApiError> {
        let limit = pull_limit(self.limit).ok_or_else(|| {
            let message = format!("must be between 1 and {MAX_PULL_LIMIT}");
            ApiError::validation_field("limit", message)
        })?;
        let after = match self.after_id {
            Some(id) => SyncCursor {
                revision: self.after_revision,
                id,
            },
            None => SyncCursor::after_revision(self.after_revision),
        };
        Ok(ItemPull {
            after,
            horizon_revision: self.horizon_revision,
            limit,
            device: self.device_id,
        })
    }
}

{% if context.auth_enabled %}#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErasureStatusDto {
    Pending,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErasureDto {
    pub status: ErasureStatusDto,
    pub operation_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

impl From<ErasureOutcome> for ErasureDto {
    fn from(outcome: ErasureOutcome) -> Self {
        Self {
            status: match outcome.status {
                baukit_erasure::ErasureState::Pending => ErasureStatusDto::Pending,
                baukit_erasure::ErasureState::Completed => ErasureStatusDto::Completed,
                baukit_erasure::ErasureState::Failed => ErasureStatusDto::Failed,
            },
            operation_id: outcome.operation_id,
            completed_at: outcome
                .completed_at
                .map(|time| time.display_with_offset(jiff::tz::Offset::UTC).to_string()),
        }
    }
}

pub const ERASURE_KEY: IdempotencyKeyRule = IdempotencyKeyRule::new(16, 128);

struct ErasureKeyHeader;

impl IntoParams for ErasureKeyHeader {
    fn into_params(_: impl Fn() -> Option<ParameterIn>) -> Vec<Parameter> {
        vec![idempotency_key_parameter(
            ERASURE_KEY.min_bytes(),
            ERASURE_KEY.max_bytes(),
        )]
    }
}

#[utoipa::path(
    delete, path = "/me", security(("bearerAuth" = [])), tag = "auth",
    params(ErasureKeyHeader),
    responses(
        (status = 200, description = "Identity and product data deleted", body = ErasureDto),
        (status = 202, description = "Product data deleted; identity deletion queued", body = ErasureDto, headers(("Location" = String, description = "Operation status URL"))),
        (status = 400, description = "erasure_idempotency_key_invalid", body = ErrorEnvelope),
        (status = 401, description = "unauthenticated or profile_erased", body = ErrorEnvelope)
    )
)]
async fn erase_current_user<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let key = ERASURE_KEY.required(&headers).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "erasure_idempotency_key_invalid",
            "A valid Idempotency-Key is required",
        )
    })?;
    let erasure = &state.erasure;
    let result = erasure
        .service
        .erase(
            principal.subject(),
            principal.authenticated_at(),
            key.as_str(),
            erasure.product.as_ref(),
        )
        .await;
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => return Ok(error.into_response()),
    };
    let status = outcome.status_code();
    let location = format!("/me/erasures/{}", outcome.operation_id);
    let mut response = (status, Json(ErasureDto::from(outcome))).into_response();
    if status == StatusCode::ACCEPTED {
        response.headers_mut().insert(
            header::LOCATION,
            location.parse().map_err(ApiError::internal)?,
        );
    }
    Ok(response)
}

#[utoipa::path(
    get, path = "/me/erasures/{operationId}", security(("bearerAuth" = [])), tag = "auth",
    params(("operationId" = Uuid, Path)),
    responses(
        (status = 200, description = "Current erasure state", body = ErasureDto),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 404, description = "erasure_operation_not_found", body = ErrorEnvelope)
    )
)]
async fn erasure_status<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
    ApiPath(operation): ApiPath<Uuid>,
) -> Result<Response, ApiError> {
    let erasure = &state.erasure;
    match erasure
        .service
        .store()
        .status(principal.subject(), operation)
        .await
    {
        Ok(Some(outcome)) => Ok(Json(ErasureDto::from(outcome)).into_response()),
        Ok(None) => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "erasure_operation_not_found",
            "Erasure operation not found",
        )),
        Err(error) => Ok(error.into_response()),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CurrentUserDto {
    pub id: Uuid,
    pub subject: String,
}

#[utoipa::path(
    get,
    path = "/me",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Current internal user", body = CurrentUserDto),
        (status = 401, description = "Authentication required", body = ErrorEnvelope)
    ),
    tag = "auth"
)]
async fn current_user<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
) -> Result<Json<CurrentUserDto>, ApiError> {
    let user = state
        .users
        .resolve_subject(principal.subject(), principal.authenticated_at())
        .await
        .map_err(map_service_error)?;
    Ok(Json(CurrentUserDto {
        id: user.id,
        subject: user.subject,
    }))
}

{% endif %}#[utoipa::path(
    get,
    path = "/items",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    responses(
        (status = 200, description = "Items", body = [ItemDto]){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
{% if context.auth_enabled %}async fn list_items<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<ItemDto>>, ApiError> {
{% else %}async fn list_items<P: ApiPorts>(
    State(state): State<ApiState<P>>,
) -> Result<Json<Vec<ItemDto>>, ApiError> {
{% endif %}    let items = state
        .items
        .list({% if context.auth_enabled %}principal.subject(), caller.selection(access::ITEMS_READ){% else %}LOCAL_OWNER{% endif %})
        .await
        .map_err(map_service_error)?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok(Json(items))
}

#[utoipa::path(
    get,
    path = "/items/{id}",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    params(("id" = Uuid, Path, description = "Item identifier")),
    responses(
        (status = 200, description = "Item", body = ItemDto),
        (status = 404, description = "Not found", body = ErrorEnvelope){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
async fn get_item<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
{% if context.auth_enabled %}    principal: Principal,
    Extension(caller): Extension<Caller>,
{% endif %}) -> Result<Json<ItemDto>, ApiError> {
    state
        .items
        .get({% if context.auth_enabled %}
            principal.subject(),
            id,
            caller.selection(access::ITEMS_READ),
        {% else %}LOCAL_OWNER, id{% endif %})
        .await
        .map(ItemDto::from)
        .map(Json)
        .map_err(map_service_error)
}

#[utoipa::path(
    post,
    path = "/items",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    request_body = SaveItemRequest,
    responses(
        (status = 201, description = "Created", body = ItemDto),
        (status = 400, description = "Invalid request", body = ErrorEnvelope),
        (status = 409, description = "Conflict", body = ErrorEnvelope){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
async fn create_item<P: ApiPorts>(
    State(state): State<ApiState<P>>,
{% if context.auth_enabled %}    principal: Principal,
    Extension(caller): Extension<Caller>,
{% endif %}    ApiJson(request): ApiJson<SaveItemRequest>,
) -> Result<(StatusCode, Json<ItemDto>), ApiError> {
    let item = state
        .items
        .create({% if context.auth_enabled %}&caller, principal.subject(){% else %}LOCAL_OWNER{% endif %}, request.name)
        .await
        .map_err(map_service_error)?;
    Ok((StatusCode::CREATED, Json(item.into())))
}

#[utoipa::path(
    put,
    path = "/items/{id}",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    params(("id" = Uuid, Path, description = "Item identifier")),
    request_body = SaveItemRequest,
    responses(
        (status = 200, description = "Updated", body = ItemDto),
        (status = 400, description = "Invalid request", body = ErrorEnvelope),
        (status = 404, description = "Not found", body = ErrorEnvelope){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
async fn update_item<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
{% if context.auth_enabled %}    principal: Principal,
    Extension(caller): Extension<Caller>,
{% endif %}    ApiJson(request): ApiJson<SaveItemRequest>,
) -> Result<Json<ItemDto>, ApiError> {
    state
        .items
        .update({% if context.auth_enabled %}&caller, principal.subject(){% else %}LOCAL_OWNER{% endif %}, id, request.name)
        .await
        .map(ItemDto::from)
        .map(Json)
        .map_err(map_service_error)
}

#[utoipa::path(
    delete,
    path = "/items/{id}",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    params(("id" = Uuid, Path, description = "Item identifier")),
    responses(
        (status = 204, description = "Deleted"),
{% if context.auth_enabled %}        (status = 202, description = "Not deleted: the user has to approve it at manageUrl", body = ApprovalRequired),
{% endif %}        (status = 404, description = "Not found", body = ErrorEnvelope){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
async fn delete_item<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
{% if context.auth_enabled %}    principal: Principal,
    Extension(caller): Extension<Caller>,
{% endif %}) -> Result<{% if context.auth_enabled %}Response{% else %}StatusCode{% endif %}, ApiError> {
{% if context.auth_enabled %}    if caller.asks_first(access::ITEMS_DELETE) {
        return pending_actions::ask_to_delete(&state, &principal, &caller, id).await;
    }
{% endif %}    state
        .items
        .delete({% if context.auth_enabled %}&caller, principal.subject(){% else %}LOCAL_OWNER{% endif %}, id)
        .await
        .map_err(map_service_error)?;
    Ok(StatusCode::NO_CONTENT{% if context.auth_enabled %}.into_response(){% endif %})
}

#[utoipa::path(
    get,
    path = "/sync/items",
{% if context.auth_enabled %}    security(("bearerAuth" = [])),
{% endif %}    params(PullItemsQuery),
    responses(
        (status = 200, description = "Item changes after the cursor, deletions included", body = ItemPullPageDto),
        (status = 400, description = "Invalid cursor or limit", body = ErrorEnvelope),
        (status = 409, description = "resync_required: pull again from revision 0; details.horizonRevision names the horizon", body = ErrorEnvelope){% if context.auth_enabled %},
        (status = 401, description = "Authentication required", body = ErrorEnvelope){% endif %}
    ),
    tag = "items"
)]
async fn pull_items<P: ApiPorts>(
    State(state): State<ApiState<P>>,
{% if context.auth_enabled %}    principal: Principal,
{% endif %}    ApiQuery(query): ApiQuery<PullItemsQuery>,
) -> Result<Json<ItemPullPageDto>, ApiError> {
    let pull = query.pull()?;
    state
        .items
        .pull({% if context.auth_enabled %}principal.subject(){% else %}LOCAL_OWNER{% endif %}, pull)
        .await
        .map(|page| Json(page.into()))
        .map_err(map_service_error)
}

fn map_service_error(error: ServiceError) -> ApiError {
    match error {
{% if context.auth_enabled %}        ServiceError::Repository(RepositoryError::ProfileErased) => {
            ErasureError::ProfileErased.into()
        }
        ServiceError::Repository(RepositoryError::NoWriteFence) => {
            ErasureError::NoWriteFence.into()
        }
        ServiceError::Repository(RepositoryError::GrantRequired(denial)) => ApiError::from(denial),
        ServiceError::Repository(RepositoryError::InactiveToken) => ApiError::unauthenticated(),
        ServiceError::Repository(RepositoryError::PermissionDenied) => {
            ApiError::permission_denied()
        }
        ServiceError::Repository(RepositoryError::GrantLimitReached(denial)) => {
            ApiError::from(denial)
        }
        ServiceError::Repository(RepositoryError::MustAskFirst(denial)) => ApiError::from(denial),
        ServiceError::Repository(RepositoryError::SelectionUnsupported(denial)) => {
            ApiError::from(denial)
        }
        ServiceError::Repository(RepositoryError::OutsideSelection) => {
            ApiError::not_found("Item not found")
        }
{% endif %}        ServiceError::NotFound => ApiError::not_found("Item not found"),
        ServiceError::Invalid(DomainError::Limit(error)) => map_limit_error(error),
        ServiceError::Invalid(error) => {
            let details = BTreeMap::from([("name".to_owned(), Value::String(error.to_string()))]);
            ApiError::validation(details)
        }
        ServiceError::Repository(RepositoryError::Conflict) => {
            ApiError::conflict("Item already exists")
        }
        ServiceError::Repository(RepositoryError::ResyncRequired { horizon_revision }) => {
            ApiError::new(
                StatusCode::CONFLICT,
                RESYNC_REQUIRED_CODE,
                "Pull again from revision 0",
            )
            .with_details(BTreeMap::from([(
                HORIZON_REVISION_DETAIL.to_owned(),
                horizon_revision.into(),
            )]))
        }
        ServiceError::Repository(RepositoryError::InvalidCursor) => {
            ApiError::validation_field("afterRevision", "must not be negative")
        }
        error @ ServiceError::Repository(RepositoryError::Unavailable(_)) => {
            ApiError::unavailable(REPOSITORY_RETRY_AFTER)
                .service_wide()
                .with_cause(error)
        }
        error @ (ServiceError::Clock | ServiceError::Random(_)) => ApiError::internal(error),
    }
}

/// Retry hint for a 503 while the database or its pool cannot serve the request.
const REPOSITORY_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

pub fn map_limit_error(error: LimitError) -> ApiError {
    if matches!(
        error,
        LimitError::InvalidRange(_)
            | LimitError::JsonEncoding { .. }
            | LimitError::PolicyUnavailable(_)
    ) {
        return ApiError::internal(error);
    }
    ApiError::new(
        StatusCode::BAD_REQUEST,
        error.code(),
        "The request is invalid",
    )
    .with_details(error.details())
}

#[must_use]
pub fn openapi_document() -> utoipa::openapi::OpenApi {
    let mut document = ApiDoc::openapi();
    let metadata = OpenApiMetadata::new(
        "{{ context.app_name }} API",
        env!("CARGO_PKG_VERSION"),
{% if context.auth_enabled %}        "Generated Baukit item service. Erasure errors: erasure_idempotency_key_invalid, erasure_operation_not_found, profile_erased.",
{% else %}        "Generated Baukit item service.",
{% endif %}    );
{% if context.auth_enabled %}    let metadata = metadata.bearer_auth();
    document.merge(ConsentOpenApi::openapi());
    document.merge(credentials::CredentialOpenApi::openapi());
    document.merge(selectable::SelectableOpenApi::openapi());
    document.merge(pending_actions::PendingActionOpenApi::openapi());
    document.merge(ActivityOpenApi::openapi());
{% endif %}{% if context.auth_enabled and context.platform %}    document.merge(OrganizationMembershipOpenApi::openapi());
{% endif %}    metadata.apply_to(&mut document);
    error_response_rules().apply(&mut document);
{% if context.platform %}    let mut platform = baukit_suite::platform::PlatformOpenApi::openapi();
    layer_error_rules(ErrorResponseRules::new()).apply(&mut platform);
    document.merge(platform);
{% endif %}{% if context.auth_enabled %}    baukit_auth::access::document_access(access::ROUTES, &mut document);
{% endif %}    document
}

fn error_response_rules() -> ErrorResponseRules {
    let rules = ErrorResponseRules::new()
        .status(When::HasPathParameter, 400, "The path is invalid.")
        .status(
            When::HasRequestBody,
            400,
            "The request body is not valid JSON.",
        )
        .status(When::Always, 400, "The URL holds a NUL character.")
        .status(
            When::Always,
            413,
            "The request body is too large; every route caps bodies.",
        )
        .status(
            When::HasRequestBody,
            415,
            "The request content type is not JSON.",
        )
        .status(
            When::HasRequestBody,
            422,
            "The request body does not match the schema.",
        )
        .status(When::HasPathParameter, 404, "The resource was not found."){% if context.auth_enabled %}
        .status(
            When::Secured,
            401,
            "A valid bearer credential is required; profile_erased rejects fenced subjects.",
        )
        .status(
            When::Secured,
            403,
            "permission_denied: the route needs the user's own session or a permission that the caller lacks. grant_required: the user has to change the grant of this OAuth client at details.manageUrl. must_ask_first: the user approves each use of the permission. selection_unsupported: the user limited the credential to chosen objects, and the route cannot be limited to them.",
        ){% endif %};
    layer_error_rules(rules)
}

fn layer_error_rules(rules: ErrorResponseRules) -> ErrorResponseRules {
    rules
        .status(
            When::Always,
            429,
            "The rate limit was exceeded; wait for Retry-After.{% if context.auth_enabled %} After grant_limit_reached, wait until details.resetsAt.{% endif %}",
        )
        .status(When::Always, 500, "An internal error occurred.")
        .status(
            When::Always,
            503,
            "A dependency is unavailable; retry after Retry-After.",
        )
        .status(
            When::Always,
            504,
            "The request deadline passed; a write may have committed.",
        )
        .standard_headers()
}

#[derive(OpenApi)]
#[openapi(
    paths(list_items, get_item, create_item, update_item, delete_item, pull_items{% if context.auth_enabled %}, current_user, export::export_current_user, erase_current_user, erasure_status{% endif %}),
    components(schemas(ItemDto, SaveItemRequest, ItemChangeDto, ItemPullPageDto, ErrorEnvelope, ErrorBody{% if context.auth_enabled %}, CurrentUserDto, ErasureDto{% endif %})),
    tags(
        (name = "items", description = "Example item operations"){% if context.auth_enabled %},
        (name = "auth", description = "Protected identity example"){% endif %}
    )
)]
struct ApiDoc;

#[cfg(test)]
mod tests {
    use {{ context.app_crate }}_domain::{MAX_PULL_LIMIT, limits::check_range};

    use super::*;

    #[test]
    fn service_limit_errors_keep_their_reason_codes() {
        let error = check_range("intervalSeconds", 3599, 3600, 2678400)
            .expect_err("value should be below the minimum");
        let error = map_service_error(ServiceError::Invalid(DomainError::Limit(error)));
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.code(), "out_of_range");

        let error = Item::new(Uuid::nil(), "owner", "x".repeat(201))
            .expect_err("name should exceed the limit");
        let error = map_service_error(ServiceError::Invalid(error));
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.code(), "text_too_long");

        let error = Item::new(Uuid::nil(), "owner", "a\0b").expect_err("NUL should be rejected");
        let error = map_service_error(ServiceError::Invalid(error));
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.code(), "validation_failed");
    }

    fn query(limit: Option<usize>) -> PullItemsQuery {
        PullItemsQuery {
            after_revision: 7,
            after_id: None,
            horizon_revision: Some(9),
            limit,
            device_id: None,
        }
    }

    #[test]
    fn pull_query_accepts_limits_from_one_to_the_maximum() {
        for limit in [None, Some(1), Some(MAX_PULL_LIMIT.get())] {
            let pull = query(limit).pull().expect("limit should be accepted");
            assert_eq!(pull.after, SyncCursor::after_revision(7));
            assert_eq!(pull.horizon_revision, Some(9));
            assert_eq!(pull.device, None);
        }
    }

    #[test]
    fn pull_query_carries_the_device() {
        let device = Uuid::from_u128(7);
        let pull = PullItemsQuery {
            device_id: Some(device),
            ..query(None)
        }
        .pull()
        .expect("a device id should be accepted");
        assert_eq!(pull.device, Some(device));
    }

    #[test]
    fn pull_query_rejects_an_empty_or_oversized_page() {
        for limit in [0, MAX_PULL_LIMIT.get() + 1] {
            let error = query(Some(limit))
                .pull()
                .expect_err("limit should be rejected");
            assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        }
    }

{% if context.auth_enabled %}    #[test]
    fn a_write_outside_the_write_fence_is_a_fault_of_the_service() {
        let error = map_service_error(ServiceError::Repository(RepositoryError::NoWriteFence));
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

{% endif %}    #[test]
    fn stale_cursors_answer_resync_required_with_the_horizon() {
        let error = map_service_error(ServiceError::Repository(RepositoryError::ResyncRequired {
            horizon_revision: 12,
        }));
        assert_eq!(error.status(), StatusCode::CONFLICT);
        assert_eq!(error.code(), RESYNC_REQUIRED_CODE);
        let error = map_service_error(ServiceError::Repository(RepositoryError::InvalidCursor));
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }
}
