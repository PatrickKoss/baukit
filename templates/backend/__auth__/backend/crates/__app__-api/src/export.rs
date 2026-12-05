use std::time::Duration;

use axum::{Json, extract::State};
use baukit_audit::{AuditAction, AuditEvents as _};
use baukit_auth::Principal;
use baukit_data_subject::{
    PortableCategory, PortableExport, PortableExportError, consent::ConsentRecordDto,
};
use baukit_http::{ApiError, ErrorEnvelope};
use jiff::Timestamp;
use uuid::Uuid;

use crate::{ApiPorts, ApiState, CurrentUserDto, ItemDto, map_service_error};

const RETRY_AFTER: Duration = Duration::from_secs(5);

/// Every category this product exports. Add a category here and point the table's `export`
/// entry in `data-inventory.toml` at `GET /me/export`.
pub const EXPORT_CATEGORIES: [&str; 3] = ["profile", "items", "consents"];

#[utoipa::path(
    get,
    path = "/me/export",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Everything stored about the caller, in the baukit data subject export format version 1", body = Object),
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
        .list(principal.subject())
        .await
        .map_err(map_service_error)?;
    let consents = state
        .consent
        .history(principal.subject())
        .await
        .map_err(|_| ApiError::unavailable(RETRY_AFTER))?;
    let [profile, item, consent] = EXPORT_CATEGORIES;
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
        .map_err(|_| ApiError::unavailable(RETRY_AFTER))?;
    Ok(Json(document))
}

fn export_error(error: PortableExportError) -> ApiError {
    ApiError::internal(error)
}
