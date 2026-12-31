use std::time::Duration;

use axum::{Json, extract::State};
use baukit_audit::{AuditAction, AuditEvents as _};
use baukit_auth::{Principal, access::Selection, pending_action::PendingActionStore as _};
use baukit_data_subject::{
    PortableCategory, PortableExport, PortableExportError, consent::ConsentRecordDto,
};
use baukit_http::{ApiError, ErrorEnvelope};
use jiff::Timestamp;
use uuid::Uuid;

use crate::{
    ApiPorts, ApiState, CurrentUserDto, ItemDto,
    credentials::{AgentGrantDto, ApiTokenDto, grant_error, token_error},
    map_service_error,
    pending_actions::{ExportedPendingAction, action_error},
};

const RETRY_AFTER: Duration = Duration::from_secs(5);

/// Every category this product exports. Add a category here and point the table's `export`
/// entry in `data-inventory.toml` at `GET /me/export`.
pub const EXPORT_CATEGORIES: [&str; 7] = [
    "profile",
    "items",
    "consents",
    "api_tokens",
    "agent_grants",
    "pending_actions",
    "activity",
];

#[utoipa::path(
    get,
    path = "/me/export",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Everything stored about the caller, in the baukit data subject export format version 1. The category activity holds the newest 10000 entries of the feed; GET /me/activity reads older ones", body = Object),
        (status = 401, description = "Authentication required", body = ErrorEnvelope)
    ),
    tag = "auth"
)]
pub(crate) async fn export_current_user<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
) -> Result<Json<PortableExport>, ApiError> {
    let exported_at = Timestamp::now();
    let user = state
        .users
        .resolve_subject(principal.subject(), principal.authenticated_at())
        .await
        .map_err(map_service_error)?;
    let items = state
        .items
        .list(principal.subject(), Selection::EVERY)
        .await
        .map_err(map_service_error)?;
    let consents = state
        .consent
        .history(principal.subject())
        .await
        .map_err(|error| ApiError::unavailable(RETRY_AFTER).with_cause(error))?;
    let tokens = state.credentials.tokens.list_for_owner(user.id).await;
    let tokens = tokens
        .map_err(token_error)?
        .into_iter()
        .map(|token| ApiTokenDto::new(token, exported_at))
        .collect::<Result<Vec<_>, _>>()?;
    let grants = state.credentials.grants.list_for_owner(user.id).await;
    let grants = grants.map_err(grant_error)?.into_iter();
    let actions = state.pending_actions.store.export_for_owner(user.id).await;
    let actions = actions.map_err(action_error)?.into_iter();
    let entries = state.activity.export(user.id, exported_at).await;
    let entries = entries.map_err(|error| ApiError::unavailable(RETRY_AFTER).with_cause(error))?;
    let [
        profile,
        item,
        consent,
        api_token,
        agent_grant,
        pending_action,
        activity,
    ] = EXPORT_CATEGORIES;
    let document = vec![
        PortableCategory::from_records(
            profile,
            [CurrentUserDto {
                id: user.id,
                subject: user.subject,
            }],
        ),
        PortableCategory::from_records(item, items.into_iter().map(ItemDto::from)),
        PortableCategory::from_records(consent, consents.into_iter().map(ConsentRecordDto::from)),
        PortableCategory::from_records(api_token, tokens),
        PortableCategory::from_records(
            agent_grant,
            grants.map(|grant| AgentGrantDto::new(grant, exported_at)),
        ),
        PortableCategory::from_records(pending_action, actions.map(ExportedPendingAction::from)),
        PortableCategory::from_records(activity, entries),
    ]
    .into_iter()
    .collect::<Result<Vec<_>, _>>()
    .and_then(|categories| PortableExport::new(exported_at, categories))
    .map_err(export_error)?;
    let exported = AuditAction::OwnDataExported {
        account: principal.subject(),
        request_id: Uuid::new_v4(),
    };
    state
        .erasure
        .service
        .audit_events()
        .record(exported, exported_at)
        .await
        .map_err(|error| ApiError::unavailable(RETRY_AFTER).with_cause(error))?;
    Ok(Json(document))
}

fn export_error(error: PortableExportError) -> ApiError {
    ApiError::internal(error)
}
