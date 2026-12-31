//! The routes with which a person decides what an agent asked first.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::State,
    response::{IntoResponse as _, Response},
    routing::{get, post},
};
use baukit_auth::{
    Principal,
    access::{Caller, Selection},
    client_grant::ManageUrl,
    pending_action::{
        ApprovalRequired, NewPendingAction, PendingAction, PendingActionError, PendingActionState,
        PendingActionStore,
    },
};
use baukit_erasure::{ErasureError, is_profile_erased};
use baukit_http::{ApiError, ApiPath, ErrorEnvelope};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use {{ context.app_crate }}_ports::pending_actions::DeleteItem;
use {{ context.app_crate }}_services::ServiceError;

use crate::{
    ApiPorts, ApiState, ExportedVia, access::ITEMS_DELETE, credentials::owner_of, map_service_error,
};

/// Everything the routes of this module need.
pub struct PendingActionApi<S> {
    pub store: Arc<S>,
    /// The page on which the user decides. An agent that has to ask gets it in the answer.
    pub manage_url: ManageUrl,
}

impl<S> Clone for PendingActionApi<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            manage_url: self.manage_url.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingActionStateDto {
    Pending,
    /// The user approved it and it ran.
    Done,
    Rejected,
    /// It expired, or its token or client ended first.
    Cancelled,
}

impl From<PendingActionState> for PendingActionStateDto {
    fn from(state: PendingActionState) -> Self {
        match state {
            PendingActionState::Pending => Self::Pending,
            PendingActionState::Done => Self::Done,
            PendingActionState::Rejected => Self::Rejected,
            PendingActionState::Cancelled => Self::Cancelled,
        }
    }
}

/// The object that the action changes. Without `name` it is gone.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingTargetDto {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl From<DeleteItem> for PendingTargetDto {
    fn from(wanted: DeleteItem) -> Self {
        Self {
            id: wanted.item_id,
            name: None,
        }
    }
}

/// An approved send that did not go out, because the token or client lost its access before.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusedSendDto {
    pub at: Timestamp,
    pub code: String,
}

/// Something that an agent wants to do and may not do alone.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PendingActionDto {
    pub id: Uuid,
    /// The code of the action, such as `item.delete`.
    pub kind: String,
    pub permissions: BTreeSet<String>,
    /// `api_token` or `oauth_client`.
    pub via: &'static str,
    /// The API token or the agent grant that asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_id: Option<Uuid>,
    pub state: PendingActionStateDto,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<Timestamp>,
    /// Only while the action is pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<PendingTargetDto>,
    /// The target changed or went after the question. An approval answers 409 `action_outdated`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused_send: Option<RefusedSendDto>,
}

impl From<PendingAction> for PendingActionDto {
    fn from(action: PendingAction) -> Self {
        let target = DeleteItem::from_action(&action).map(PendingTargetDto::from);
        let ExportedVia { via, via_id } = action.via.into();
        Self {
            id: action.id,
            kind: action.kind,
            permissions: action.permissions,
            via,
            via_id,
            state: action.state.into(),
            created_at: action.created_at,
            expires_at: action.expires_at,
            decided_at: action.decided_at,
            target,
            outdated: false,
            refused_send: action.refused_send.map(|refused| RefusedSendDto {
                at: refused.at,
                code: refused.code,
            }),
        }
    }
}

/// A stored action in the export of the account, with what the agent asked for.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportedPendingAction {
    #[serde(flatten)]
    action: PendingActionDto,
    /// Only while the action is pending. The decision deletes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<Value>,
}

impl From<PendingAction> for ExportedPendingAction {
    fn from(mut action: PendingAction) -> Self {
        let wanted = DeleteItem::from_action(&action);
        let payload = action.payload.take();
        let mut action = PendingActionDto::from(action);
        action.target = wanted.map(PendingTargetDto::from);
        Self { action, payload }
    }
}

pub(crate) fn pending_action_routes<P: ApiPorts>() -> Router<ApiState<P>> {
    Router::new()
        .route("/pending-actions", get(list_pending_actions::<P>))
        .route(
            "/pending-actions/{id}/approve",
            post(approve_pending_action::<P>),
        )
        .route(
            "/pending-actions/{id}/reject",
            post(reject_pending_action::<P>),
        )
}

/// Stores the question of `caller` instead of deleting the item.
pub(crate) async fn ask_to_delete<P: ApiPorts>(
    state: &ApiState<P>,
    principal: &Principal,
    caller: &Caller,
    item_id: Uuid,
) -> Result<Response, ApiError> {
    let revision = state
        .items
        .revision(principal.subject(), item_id, caller.selection(ITEMS_DELETE))
        .await
        .map_err(map_service_error)?;
    let owner = owner_of(state, principal).await?;
    let payload =
        serde_json::to_value(DeleteItem { item_id, revision }).map_err(ApiError::internal)?;
    let question = NewPendingAction::new(owner, caller, DeleteItem::KIND, &[ITEMS_DELETE], payload)
        .map_err(|error| action_error(error.into()))?
        .about(&item_id.to_string());
    let actions = &state.pending_actions;
    let action = actions.store.ask(question).await.map_err(action_error)?;
    Ok(ApprovalRequired::new(&action, caller)
        .with_manage_url(&actions.manage_url)
        .into_response())
}

fn existing<T>(found: Result<T, ServiceError>) -> Result<Option<T>, ApiError> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(ServiceError::NotFound) => Ok(None),
        Err(error) => Err(map_service_error(error)),
    }
}

/// Adds the current name of the item, and whether an approval would still find what the agent saw.
async fn describe<P: ApiPorts>(
    state: &ApiState<P>,
    principal: &Principal,
    action: PendingAction,
) -> Result<PendingActionDto, ApiError> {
    let wanted = DeleteItem::from_action(&action);
    let mut shown = PendingActionDto::from(action);
    let (Some(wanted), Some(target)) = (wanted, &mut shown.target) else {
        return Ok(shown);
    };
    let owner = principal.subject();
    let every = Selection::EVERY;
    let revision = existing(state.items.revision(owner, wanted.item_id, every).await)?;
    let item = existing(state.items.get(owner, wanted.item_id, every).await)?;
    target.name = item.map(|item| item.name);
    shown.outdated = target.name.is_none() || revision != Some(wanted.revision);
    Ok(shown)
}

#[utoipa::path(
    get, path = "/pending-actions", security(("bearerAuth" = [])), tag = "permissions",
    responses((status = 200, description = "At most 200 actions, pending ones first, then newest first", body = [PendingActionDto]))
)]
async fn list_pending_actions<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    Extension(caller): Extension<Caller>,
    principal: Principal,
) -> Result<Json<Vec<PendingActionDto>>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let store = &state.pending_actions.store;
    let actions = store.list_for_owner(&caller, owner).await;
    let mut listed = Vec::new();
    for action in actions.map_err(action_error)? {
        listed.push(describe(&state, &principal, action).await?);
    }
    Ok(Json(listed))
}

#[utoipa::path(
    post, path = "/pending-actions/{id}/approve", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "It ran", body = PendingActionDto),
        (status = 403, description = "permission_denied: the user may no longer do this, and the action still waits", body = ErrorEnvelope),
        (status = 404, description = "The account has no such action", body = ErrorEnvelope),
        (status = 409, description = "action_decided: details.state is its final state. action_outdated: the item changed after the question, and nothing ran", body = ErrorEnvelope)
    )
)]
async fn approve_pending_action<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    Extension(caller): Extension<Caller>,
    principal: Principal,
) -> Result<Json<PendingActionDto>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let approved = state
        .pending_actions
        .store
        .approve(&caller, owner, id)
        .await;
    Ok(Json(approved.map_err(action_error)?.into()))
}

#[utoipa::path(
    post, path = "/pending-actions/{id}/reject", security(("bearerAuth" = [])), tag = "permissions",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "It will not run", body = PendingActionDto),
        (status = 404, description = "The account has no such action", body = ErrorEnvelope),
        (status = 409, description = "action_decided: details.state is its final state", body = ErrorEnvelope)
    )
)]
async fn reject_pending_action<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    ApiPath(id): ApiPath<Uuid>,
    Extension(caller): Extension<Caller>,
    principal: Principal,
) -> Result<Json<PendingActionDto>, ApiError> {
    let owner = owner_of(&state, &principal).await?;
    let rejected = state.pending_actions.store.reject(&caller, owner, id).await;
    Ok(Json(rejected.map_err(action_error)?.into()))
}

pub(crate) fn action_error(error: PendingActionError) -> ApiError {
    if is_profile_erased(&error) {
        return ErasureError::ProfileErased.into();
    }
    error.into()
}

#[derive(OpenApi)]
#[openapi(paths(list_pending_actions, approve_pending_action, reject_pending_action))]
pub(crate) struct PendingActionOpenApi;
