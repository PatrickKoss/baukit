//! Audit record shared by the operator routes of the operations listener.

use axum::http::StatusCode;
use baukit_audit::{AuditAction, AuditError, AuditEvents, Code};
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_http::ApiError;

/// The principal that logs and audit entries of the operator routes name: the holder of the
/// operations admin token. Operators share the token, so it names no person.
pub const ADMIN_PRINCIPAL: &str = "ops-admin-token";

const AUDIT_RETRY_AFTER_SECONDS: u64 = 5;

/// Records a `config_changed` event for `key`. A route that gets an error answers with it and
/// changes nothing.
pub(crate) async fn record_operator_change(
    audit: &impl AuditEvents,
    key: &str,
) -> Result<(), ApiError> {
    record(audit, key).await.map_err(|error| {
        tracing::error!(%error, key, "operator change not audited; nothing changed");
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "audit_unavailable",
            "The change could not be recorded. Retry later.",
        )
        .with_retry_after(AUDIT_RETRY_AFTER_SECONDS)
    })
}

async fn record(audit: &impl AuditEvents, key: &str) -> Result<(), AuditError> {
    let key = Code::new(key)?;
    let action = AuditAction::ConfigChanged {
        actor: Some(ADMIN_PRINCIPAL),
        key: &key,
    };
    audit.record(action, SystemClock.now()).await
}
