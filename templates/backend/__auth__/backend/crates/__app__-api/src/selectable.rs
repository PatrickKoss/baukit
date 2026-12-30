//! The objects of the account that the user can limit an API token or a connected client to.

use std::collections::BTreeMap;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use baukit_auth::{
    Principal,
    access::{MAX_CHOSEN_OBJECTS, MAX_PERMISSION_LENGTH},
    chosen_objects::{
        CheckedObjects, INVALID_RESOURCES_CODE, InvalidResources, ObjectCheckError,
        SelectableObject, SelectableObjects, SelectableObjectsError, SelectablePage,
        SelectableQuery,
    },
    client_grant::LimitChange,
};
use baukit_http::{ApiError, ApiPath, ApiQuery, ErrorEnvelope};
use serde::{Deserialize, Serialize};
use utoipa::{
    IntoParams, OpenApi, PartialSchema, ToSchema,
    openapi::{ArrayBuilder, KnownFormat, ObjectBuilder, RefOr, Schema, SchemaFormat, Type},
};
use uuid::Uuid;

use crate::{ApiPorts, ApiState, credentials::RETRY_AFTER, credentials::owner_of};

const MAX_SEARCH_LENGTH: usize = 200;
const UUID_LENGTH: usize = 36;
const UUID_PATTERN: &str = "[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}";

/// The chosen objects by type.
pub(crate) type ChosenIds = BTreeMap<String, Vec<Uuid>>;

/// An object that a credential can be limited to.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectableObjectDto {
    pub id: Uuid,
    pub name: String,
}

impl From<SelectableObject> for SelectableObjectDto {
    fn from(object: SelectableObject) -> Self {
        Self {
            id: object.id,
            name: object.name,
        }
    }
}

/// One page of objects, newest first.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectableObjectListDto {
    #[schema(max_items = 100)]
    pub items: Vec<SelectableObjectDto>,
    /// Pass it as `cursor` for the next page. Absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl From<SelectablePage> for SelectableObjectListDto {
    fn from(page: SelectablePage) -> Self {
        Self {
            items: page.items.into_iter().map(Into::into).collect(),
            next_cursor: page.next_cursor,
        }
    }
}

#[derive(Clone, Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct SelectableParams {
    /// A part of the name.
    #[param(max_length = 200)]
    pub search: Option<String>,
    #[param(schema_with = ids_schema, required = false)]
    pub ids: Option<String>,
    /// The `nextCursor` of the page before.
    pub cursor: Option<String>,
}

fn ids_schema() -> ObjectBuilder {
    ObjectBuilder::new()
        .schema_type(Type::String)
        .description(Some(
            "At most 100 ids, separated by commas. The answer has the names of those that still exist, \
             on one page.",
        ))
        .max_length(Some(MAX_CHOSEN_OBJECTS * (UUID_LENGTH + 1) - 1))
        .pattern(Some(format!("^{UUID_PATTERN}(,{UUID_PATTERN})*$")))
}

/// The objects of a request by type, in the schema only.
pub(crate) enum ChosenResources {}

impl ToSchema for ChosenResources {}

impl PartialSchema for ChosenResources {
    fn schema() -> RefOr<Schema> {
        let id = ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Uuid)));
        let ids = ArrayBuilder::new()
            .items(id)
            .min_items(Some(1))
            .max_items(Some(MAX_CHOSEN_OBJECTS));
        let object_type = ObjectBuilder::new()
            .schema_type(Type::String)
            .max_length(Some(MAX_PERMISSION_LENGTH))
            .pattern(Some("^[a-z0-9._-]+$"));
        ObjectBuilder::new()
            .schema_type(Type::Object)
            .description(Some("1 to 100 objects for each type"))
            .property_names(Some(object_type))
            .additional_properties(Some(ids))
            .min_properties(Some(1))
            .into()
    }
}

pub(crate) fn selectable_routes<P: ApiPorts>() -> Router<ApiState<P>> {
    Router::new().route("/selectable/{type}", get(list_selectable_objects::<P>))
}

#[utoipa::path(
    get, path = "/selectable/{type}", security(("bearerAuth" = [])), tag = "permissions",
    params(("type" = String, Path, description = "The `within` of a permission"), SelectableParams),
    responses(
        (status = 200, description = "At most 50 objects, newest first, or the objects of `ids`", body = SelectableObjectListDto),
        (status = 404, description = "object_type_not_found: no permission can be limited to this type", body = ErrorEnvelope)
    )
)]
async fn list_selectable_objects<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(object_type): ApiPath<String>,
    ApiQuery(params): ApiQuery<SelectableParams>,
    principal: Principal,
) -> Result<Json<SelectableObjectListDto>, ApiError> {
    if !state.credentials.can_be_limited_to(&object_type) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "object_type_not_found",
            "No permission can be limited to this type",
        ));
    }
    let search = params.search.as_deref().map(str::trim).unwrap_or_default();
    if search.chars().count() > MAX_SEARCH_LENGTH {
        let message = format!("must have at most {MAX_SEARCH_LENGTH} characters");
        return Err(ApiError::validation_field("search", message));
    }
    let ids = params.ids.as_deref().map(parsed_ids).transpose()?;
    let owner = owner_of(&state, &principal).await?;
    let objects = &state.credentials.objects;
    let page = match ids {
        Some(ids) => objects
            .named(owner, &object_type, &ids)
            .await
            .map(|items| SelectablePage {
                items,
                next_cursor: None,
            }),
        None => {
            let query = SelectableQuery {
                search: Some(search).filter(|search| !search.is_empty()),
                cursor: params.cursor.as_deref(),
            };
            objects.page(owner, &object_type, query).await
        }
    };
    Ok(Json(page.map_err(objects_error)?.into()))
}

fn parsed_ids(ids: &str) -> Result<Vec<Uuid>, ApiError> {
    let refused = || {
        let message = format!("must be 1 to {MAX_CHOSEN_OBJECTS} ids, separated by commas");
        ApiError::validation_field("ids", message)
    };
    let ids: Result<Vec<Uuid>, _> = ids
        .split(',')
        .take(MAX_CHOSEN_OBJECTS + 1)
        .map(str::parse)
        .collect();
    ids.ok()
        .filter(|ids| ids.len() <= MAX_CHOSEN_OBJECTS)
        .ok_or_else(refused)
}

/// Compares what the user chose with what the account has.
pub(crate) async fn checked(
    objects: &impl SelectableObjects,
    owner: Uuid,
    wanted: LimitChange<ChosenIds>,
) -> Result<LimitChange<CheckedObjects>, ApiError> {
    Ok(match wanted {
        LimitChange::Keep => LimitChange::Keep,
        LimitChange::Remove => LimitChange::Remove,
        LimitChange::Set(ids) => LimitChange::Set(
            CheckedObjects::check(objects, owner, ids)
                .await
                .map_err(check_error)?,
        ),
    })
}

fn check_error(error: ObjectCheckError) -> ApiError {
    match error {
        ObjectCheckError::Invalid(refused) => invalid_resources(refused),
        ObjectCheckError::Storage(error) => objects_error(error),
    }
}

pub(crate) fn invalid_resources(refused: InvalidResources) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        INVALID_RESOURCES_CODE,
        refused.to_string(),
    )
}

fn objects_error(error: SelectableObjectsError) -> ApiError {
    match error {
        SelectableObjectsError::InvalidCursor => {
            ApiError::validation_field("cursor", error.to_string())
        }
        SelectableObjectsError::Storage(_) => ApiError::unavailable(RETRY_AFTER).with_cause(error),
    }
}

#[derive(OpenApi)]
#[openapi(paths(list_selectable_objects))]
pub(crate) struct SelectableOpenApi;
