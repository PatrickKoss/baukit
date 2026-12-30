//! The routes with which a person manages API tokens and connected OAuth clients.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get, patch, post},
};
use baukit_auth::{
    ApiToken, ApiTokenError, ApiTokenService, MAX_API_TOKEN_LIFETIME, NewApiToken, Principal,
    access::{ChosenObjects, MAX_PERMISSION_LENGTH, Permission, permissions_schema},
    ask_first::AskFirstChange,
    chosen_objects::ResourcesChange,
    client_grant::{
        ClientGrant, ClientGrantChange, ClientGrantError, ClientGrantService, LimitChange,
    },
};
use baukit_erasure::{ErasureError, is_profile_erased};
use baukit_http::{ApiError, ApiJson, ApiPath, ErrorEnvelope};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{
    OpenApi, PartialSchema, ToSchema,
    openapi::{ObjectBuilder, RefOr, Schema, Type},
};
use uuid::Uuid;

use crate::{
    ApiPorts, ApiState, map_service_error,
    selectable::{ChosenIds, ChosenResources, checked, invalid_resources},
};

pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(5);
const NO_EXPIRY: &str = "an API token has no expiry";
const HOURS_PER_DAY: i64 = 24;
const MAX_TOKEN_DAYS: i64 = MAX_API_TOKEN_LIFETIME.as_hours() / HOURS_PER_DAY;

/// Everything the routes of this module need.
pub struct CredentialApi<T, G, O> {
    pub tokens: ApiTokenService<T>,
    pub grants: ClientGrantService<G>,
    /// What a credential can be limited to.
    pub objects: Arc<O>,
    /// Every permission the product has. A token or a client gets no other.
    pub permissions: Arc<[Permission]>,
}

impl<T, G, O> Clone for CredentialApi<T, G, O> {
    fn clone(&self) -> Self {
        Self {
            tokens: self.tokens.clone(),
            grants: self.grants.clone(),
            objects: Arc::clone(&self.objects),
            permissions: Arc::clone(&self.permissions),
        }
    }
}

impl<T, G, O> CredentialApi<T, G, O> {
    pub(crate) fn can_be_limited_to(&self, object_type: &str) -> bool {
        self.permissions
            .iter()
            .any(|permission| permission.object_type() == Some(object_type))
    }

    fn refuse_unknown(&self, wanted: &BTreeSet<String>) -> Result<(), ApiError> {
        let unknown: Vec<Value> = wanted
            .iter()
            .filter(|wanted| {
                !self
                    .permissions
                    .iter()
                    .any(|permission| permission.as_str() == wanted.as_str())
            })
            .map(|unknown| Value::String(unknown.clone()))
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let details = BTreeMap::from([("permissions".to_owned(), Value::Array(unknown))]);
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "unknown_permission",
            "The product has no such permission",
        )
        .with_details(details))
    }
}

/// Every permission of the product, as `backend/permissions.json` lists them.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionListDto {
    pub version: u32,
    pub permissions: Vec<PermissionDto>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionDto {
    pub scope: String,
    pub action: String,
    /// A newly connected OAuth client gets this permission when its token asks for it.
    pub on_by_default: bool,
    /// The user can choose to approve each use. Absent when they cannot.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub askable: bool,
    /// The type of the objects that the user can limit this permission to. `GET /selectable/{type}`
    /// lists them. Absent when it always reaches everything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
}

fn chosen_ids(chosen: &ChosenObjects) -> Option<ChosenIds> {
    (!chosen.is_empty()).then(|| chosen.by_type().clone())
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiTokenDto {
    pub id: Uuid,
    pub name: String,
    /// The first characters of the token, so a person can tell two tokens apart.
    pub display_prefix: String,
    pub permissions: BTreeSet<String>,
    /// The permissions whose every use needs the approval of the user.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the permissions reach, by type. `null` is every object.
    #[schema(value_type = Option<BTreeMap<String, Vec<Uuid>>>)]
    pub resources: Option<ChosenIds>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<Timestamp>,
    /// Neither revoked nor expired.
    pub active: bool,
}

impl ApiTokenDto {
    pub(crate) fn new(token: ApiToken, now: Timestamp) -> Result<Self, ApiError> {
        let active = token.is_active_at(now);
        Ok(Self {
            id: token.id,
            name: token.name,
            display_prefix: token.display_prefix,
            permissions: token.grants,
            ask_first: token.ask_first,
            write_limit_per_day: token.write_limit_per_day,
            spend_limit_per_day: token.spend_limit_per_day,
            resources: chosen_ids(&token.resources),
            created_at: token.created_at,
            expires_at: token
                .expires_at
                .ok_or_else(|| ApiError::internal(std::io::Error::other(NO_EXPIRY)))?,
            last_used_at: token.last_used_at,
            revoked_at: token.revoked_at,
            active,
        })
    }
}

/// The answer to a creation. `token` is in no other answer.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatedApiTokenDto {
    pub id: Uuid,
    pub name: String,
    pub display_prefix: String,
    pub permissions: BTreeSet<String>,
    /// The permissions whose every use needs the approval of the user.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the permissions reach, by type. `null` is every object.
    #[schema(value_type = Option<BTreeMap<String, Vec<Uuid>>>)]
    pub resources: Option<ChosenIds>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub active: bool,
    /// The secret. The server keeps only its hash, so show it once.
    pub token: String,
}

/// A permission of the product in a request, in the schema only.
enum PermissionName {}

impl ToSchema for PermissionName {}

impl PartialSchema for PermissionName {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .description(Some(
                "The `scope` of a permission that `GET /permissions` lists",
            ))
            .max_length(Some(MAX_PERMISSION_LENGTH))
            .pattern(Some("^[a-z0-9._-]+:(read|write|delete|send|spend|fetch)$"))
            .into()
    }
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateApiTokenRequest {
    #[schema(
        min_length = 1,
        max_length = 100,
        pattern = r"^[^\u0000]*[^\s\u0000\u0085][^\u0000]*$"
    )]
    pub name: String,
    #[schema(value_type = BTreeSet<PermissionName>, min_items = 1, max_items = 64)]
    pub permissions: BTreeSet<String>,
    /// The permissions whose every use needs the approval of the user. Without it the product
    /// decides.
    #[schema(value_type = Option<BTreeSet<PermissionName>>, max_items = 64)]
    pub ask_first: Option<BTreeSet<String>>,
    /// Most writes on one day in UTC. Without it there is no limit.
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC. Without it there is no limit.
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// 1 to 100 objects for each type that `permissions` can be limited to. Without it the token reaches
    /// every object.
    #[schema(value_type = Option<ChosenResources>)]
    pub resources: Option<ChosenIds>,
    /// Offer 90 days as the default of the form.
    #[schema(minimum = 1, maximum = 365)]
    pub expires_in_days: i64,
}

/// An OAuth client that is connected to the account.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentGrantDto {
    pub id: Uuid,
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub permissions: BTreeSet<String>,
    /// The permissions whose every use needs the approval of the user.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC. Without it there is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the permissions reach, by type. `null` is every object.
    #[schema(value_type = Option<BTreeMap<String, Vec<Uuid>>>)]
    pub resources: Option<ChosenIds>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<Timestamp>,
    /// Neither revoked nor expired.
    pub active: bool,
}

impl AgentGrantDto {
    pub(crate) fn new(grant: ClientGrant, now: Timestamp) -> Self {
        let active = grant.is_active_at(now);
        Self {
            id: grant.id,
            client_id: grant.client_id,
            label: grant.label,
            permissions: grant.permissions,
            ask_first: grant.ask_first,
            write_limit_per_day: grant.write_limit_per_day,
            spend_limit_per_day: grant.spend_limit_per_day,
            resources: chosen_ids(&grant.resources),
            created_at: grant.created_at,
            expires_at: grant.expires_at,
            last_used_at: grant.last_used_at,
            revoked_at: grant.revoked_at,
            active,
        }
    }
}

/// Replaces the label, the permissions and the expiry. Without `label` the client has no name.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeAgentGrantRequest {
    #[schema(
        min_length = 1,
        max_length = 100,
        pattern = r"^[^\u0000]*[^\s\u0000\u0085][^\u0000]*$"
    )]
    pub label: Option<String>,
    #[schema(value_type = BTreeSet<PermissionName>, max_items = 64)]
    pub permissions: BTreeSet<String>,
    /// The permissions whose every use needs the approval of the user. Without it they stay.
    #[serde(default)]
    #[schema(value_type = Option<BTreeSet<PermissionName>>, max_items = 64)]
    pub ask_first: AskFirstChange,
    /// Most writes on one day in UTC. Without it the limit stays, and `null` removes it.
    #[serde(default)]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub write_limit_per_day: LimitChange,
    /// Most units to spend on one day in UTC. Without it the limit stays, and `null` removes it.
    #[serde(default)]
    #[schema(value_type = Option<u32>, format = Int64, minimum = 1, maximum = 4_294_967_295_i64)]
    pub spend_limit_per_day: LimitChange,
    /// 1 to 100 objects for each type that `permissions` can be limited to. Without it the objects stay,
    /// and `null` removes the limit.
    #[serde(default)]
    #[schema(value_type = Option<ChosenResources>)]
    pub resources: LimitChange<ChosenIds>,
    /// In the future and at most 365 days away.
    pub expires_at: Timestamp,
}

pub(crate) fn credential_routes<P: ApiPorts>() -> Router<ApiState<P>> {
    Router::new()
        .route("/permissions", get(list_permissions::<P>))
        .route(
            "/api-tokens",
            get(list_api_tokens::<P>).post(create_api_token::<P>),
        )
        .route("/api-tokens/{id}", delete(revoke_api_token::<P>))
        .route("/agent-grants", get(list_agent_grants::<P>))
        .route(
            "/agent-grants/{id}",
            patch(change_agent_grant::<P>).delete(revoke_agent_grant::<P>),
        )
        .route(
            "/agent-grants/{id}/reconnect",
            post(reconnect_agent_grant::<P>),
        )
}

pub(crate) async fn owner_of<P: ApiPorts>(
    state: &ApiState<P>,
    principal: &Principal,
) -> Result<Uuid, ApiError> {
    let user = state
        .users
        .resolve_subject(principal.subject(), principal.authenticated_at())
        .await
        .map_err(map_service_error)?;
    Ok(user.id)
}

#[utoipa::path(
    get, path = "/permissions", security(("bearerAuth" = [])), tag = "permissions",
    responses((status = 200, description = "Permissions of the product", body = PermissionListDto))
)]
async fn list_permissions<P: ApiPorts>(State(state): State<ApiState<P>>) -> Json<Value> {
    Json(permissions_schema(
        state.credentials.permissions.iter().copied(),
    ))
}

#[utoipa::path(
    get, path = "/api-tokens", security(("bearerAuth" = [])), tag = "permissions",
    responses((status = 200, description = "At most 200 tokens, active ones first, then newest first", body = [ApiTokenDto]))
)]
async fn list_api_tokens<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
) -> Result<Json<Vec<ApiTokenDto>>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let tokens = state.credentials.tokens.list_for_owner(owner).await;
    let now = Timestamp::now();
    let tokens = tokens
        .map_err(token_error)?
        .into_iter()
        .map(|token| ApiTokenDto::new(token, now));
    Ok(Json(tokens.collect::<Result<_, _>>()?))
}

#[utoipa::path(
    post, path = "/api-tokens", security(("bearerAuth" = [])), tag = "permissions",
    request_body = CreateApiTokenRequest,
    responses(
        (status = 201, description = "The token and its secret, which no other answer has", body = CreatedApiTokenDto),
        (status = 400, description = "validation_failed, unknown_permission, or invalid_resources when `resources` names no object, too many, one that the account does not have, or a type that no permission of the credential uses", body = ErrorEnvelope),
        (status = 409, description = "api_token_limit_reached; details.limit is the most active tokens an account can have", body = ErrorEnvelope)
    )
)]
async fn create_api_token<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
    ApiJson(request): ApiJson<CreateApiTokenRequest>,
) -> Result<(StatusCode, Json<CreatedApiTokenDto>), ApiError> {
    if !(1..=MAX_TOKEN_DAYS).contains(&request.expires_in_days) {
        return Err(token_error(ApiTokenError::InvalidExpiry));
    }
    state.credentials.refuse_unknown(&request.permissions)?;
    let owner = owner_of(&state, &principal).await?;
    let now = Timestamp::now();
    let lifetime = SignedDuration::from_hours(request.expires_in_days * HOURS_PER_DAY);
    let resources = request
        .resources
        .map_or(LimitChange::Keep, LimitChange::Set);
    let resources = checked(&*state.credentials.objects, owner, resources).await?;
    let wanted = NewApiToken {
        ask_first: request.ask_first,
        write_limit_per_day: request.write_limit_per_day,
        spend_limit_per_day: request.spend_limit_per_day,
        resources: resources.applied_to(None),
        ..NewApiToken::new(request.name, request.permissions, now + lifetime)
    };
    let issued = state
        .credentials
        .tokens
        .issue_at(owner, wanted, now)
        .await
        .map_err(token_error)?;
    let shown = ApiTokenDto::new(issued.token, now)?;
    let created = CreatedApiTokenDto {
        id: shown.id,
        name: shown.name,
        display_prefix: shown.display_prefix,
        permissions: shown.permissions,
        ask_first: shown.ask_first,
        write_limit_per_day: shown.write_limit_per_day,
        spend_limit_per_day: shown.spend_limit_per_day,
        resources: shown.resources,
        created_at: shown.created_at,
        expires_at: shown.expires_at,
        active: shown.active,
        token: issued.secret,
    };
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    delete, path = "/api-tokens/{id}", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Revoked"),
        (status = 404, description = "api_token_not_found", body = ErrorEnvelope)
    )
)]
async fn revoke_api_token<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    principal: Principal,
) -> Result<StatusCode, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let revoked = state.credentials.tokens.revoke(owner, id).await;
    revoked.map_err(token_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get, path = "/agent-grants", security(("bearerAuth" = [])), tag = "permissions",
    responses((status = 200, description = "At most 200 connected OAuth clients, active ones first, then newest first", body = [AgentGrantDto]))
)]
async fn list_agent_grants<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
) -> Result<Json<Vec<AgentGrantDto>>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let grants = state.credentials.grants.list_for_owner(owner).await;
    let now = Timestamp::now();
    let grants = grants
        .map_err(grant_error)?
        .into_iter()
        .map(|grant| AgentGrantDto::new(grant, now));
    Ok(Json(grants.collect()))
}

#[utoipa::path(
    patch, path = "/agent-grants/{id}", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    request_body = ChangeAgentGrantRequest,
    responses(
        (status = 200, description = "The changed grant", body = AgentGrantDto),
        (status = 400, description = "validation_failed, unknown_permission, or invalid_resources when `resources` names no object, too many, one that the account does not have, or a type that no permission of the credential uses", body = ErrorEnvelope),
        (status = 404, description = "agent_grant_not_found, also for a revoked or expired grant", body = ErrorEnvelope)
    )
)]
async fn change_agent_grant<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    principal: Principal,
    ApiJson(request): ApiJson<ChangeAgentGrantRequest>,
) -> Result<Json<AgentGrantDto>, ApiError> {
    state.credentials.refuse_unknown(&request.permissions)?;
    let owner = owner_of(&state, &principal).await?;
    let resources = checked(&*state.credentials.objects, owner, request.resources).await?;
    let change = ClientGrantChange {
        label: request.label,
        permissions: request.permissions,
        ask_first: request.ask_first,
        write_limit_per_day: request.write_limit_per_day,
        spend_limit_per_day: request.spend_limit_per_day,
        resources: ResourcesChange::from(resources),
        expires_at: request.expires_at,
    };
    let changed = state.credentials.grants.change(owner, id, change).await;
    let changed = changed.map_err(grant_error)?;
    Ok(Json(AgentGrantDto::new(changed, Timestamp::now())))
}

#[utoipa::path(
    delete, path = "/agent-grants/{id}", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Revoked"),
        (status = 404, description = "agent_grant_not_found, also for a revoked grant", body = ErrorEnvelope)
    )
)]
async fn revoke_agent_grant<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    principal: Principal,
) -> Result<StatusCode, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let revoked = state.credentials.grants.revoke(owner, id).await;
    revoked.map_err(grant_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/agent-grants/{id}/reconnect", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "A new grant for the same client, with a new id and the default permissions", body = AgentGrantDto),
        (status = 404, description = "agent_grant_not_found, also for an active grant", body = ErrorEnvelope)
    )
)]
async fn reconnect_agent_grant<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    principal: Principal,
) -> Result<Json<AgentGrantDto>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let grant = state.credentials.grants.reconnect(owner, id).await;
    let grant = grant.map_err(grant_error)?;
    Ok(Json(AgentGrantDto::new(grant, Timestamp::now())))
}

pub(crate) fn token_error(error: ApiTokenError) -> ApiError {
    if is_profile_erased(&error) {
        return ErasureError::ProfileErased.into();
    }
    match error {
        ApiTokenError::InvalidName => ApiError::validation_field("name", error.to_string()),
        ApiTokenError::InvalidExpiry => ApiError::validation_field(
            "expiresInDays",
            format!("must be between 1 and {MAX_TOKEN_DAYS}"),
        ),
        ApiTokenError::InvalidGrants => {
            ApiError::validation_field("permissions", error.to_string())
        }
        ApiTokenError::InvalidResources(refused) => invalid_resources(refused),
        ApiTokenError::NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "api_token_not_found",
            "API token not found",
        ),
        ApiTokenError::PolicyRejected(rejection) => ApiError::new(
            StatusCode::CONFLICT,
            rejection.code(),
            "The account has the most active API tokens it can have",
        )
        .with_details(
            rejection
                .details()
                .iter()
                .map(|(name, value)| (name.clone(), Value::from(*value)))
                .collect(),
        ),
        ApiTokenError::Storage(source) => ApiError::unavailable(RETRY_AFTER).with_cause(source),
        error @ (ApiTokenError::Invalid | ApiTokenError::Expired) => ApiError::internal(error),
    }
}

pub(crate) fn grant_error(error: ClientGrantError) -> ApiError {
    if is_profile_erased(&error) {
        return ErasureError::ProfileErased.into();
    }
    match error {
        ClientGrantError::InvalidLabel => ApiError::validation_field("label", error.to_string()),
        ClientGrantError::InvalidExpiry => {
            ApiError::validation_field("expiresAt", error.to_string())
        }
        ClientGrantError::InvalidPermissions => {
            ApiError::validation_field("permissions", error.to_string())
        }
        ClientGrantError::InvalidResources(refused) => invalid_resources(refused),
        ClientGrantError::NotFound => ApiError::new(
            StatusCode::NOT_FOUND,
            "agent_grant_not_found",
            "Agent grant not found",
        ),
        ClientGrantError::Storage(source) => ApiError::unavailable(RETRY_AFTER).with_cause(source),
        error @ (ClientGrantError::UnidentifiedClient
        | ClientGrantError::Revoked
        | ClientGrantError::Expired) => ApiError::internal(error),
    }
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_permissions,
        list_api_tokens,
        create_api_token,
        revoke_api_token,
        list_agent_grants,
        change_agent_grant,
        revoke_agent_grant,
        reconnect_agent_grant
    ),
    tags((name = "permissions", description = "API tokens and connected OAuth clients of the account"))
)]
pub(crate) struct CredentialOpenApi;
