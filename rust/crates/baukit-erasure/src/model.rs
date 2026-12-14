//! The receipts, states and errors every erasure store shares, and the product callback.

use std::{future::Future, pin::Pin, time::Duration};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_audit::AuditError;
use baukit_credential_vault::managed::ManagedKeyError;
use baukit_http::ApiError;
use baukit_jobs::{StoreError, database_error_without_values};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::PgUnitOfWork;

/// Persistent erasure state.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum ErasureState {
    /// Product rows are gone; provider deletion is queued.
    Pending,
    /// Product erasure and any requested provider deletion finished.
    Completed,
    /// Provider deletion failed and no job will retry it, as in the ErasureSaga model. An
    /// operator repairs the cause and requeues the failed job, which returns the operation to
    /// [`Self::Pending`].
    Failed,
}
/// Safe response and replay receipt.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ErasureOutcome {
    /// Current operation state.
    pub status: ErasureState,
    /// Opaque operation identifier, required on every wire receipt.
    pub operation_id: Uuid,
    /// Completion timestamp, present only after success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<Timestamp>,
}
impl ErasureOutcome {
    /// HTTP response code for DELETE and its replay receipt.
    pub fn status_code(&self) -> StatusCode {
        match self.status {
            ErasureState::Pending => StatusCode::ACCEPTED,
            ErasureState::Completed | ErasureState::Failed => StatusCode::OK,
        }
    }
}
/// Read-only admission result before external erasure notifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErasurePreflight {
    /// The request passed validation and can attempt erasure.
    Proceed,
    /// The key already has a receipt for this subject. Do not notify again.
    Replay(ErasureOutcome),
}
/// Errors before durable acceptance. Database errors may require client reconciliation.
#[derive(Debug, thiserror::Error)]
pub enum ErasureError {
    /// Required 16..128 visible ASCII key is missing or invalid.
    #[error("invalid erasure idempotency key")]
    InvalidKey,
    /// The key already belongs to another subject.
    #[error("erasure idempotency conflict")]
    Conflict,
    /// This session cannot start another operation or recreate its profile after erasure.
    #[error("profile erased")]
    ProfileErased,
    /// Unsafe or incomplete service configuration.
    #[error("invalid erasure configuration")]
    Configuration,
    /// The subject is not one well-formed provider path segment, see
    /// [`crate::kernel::is_well_formed_subject`]. Nothing was written or queued.
    #[error("invalid erasure subject")]
    InvalidSubject,
    /// Database operation failed.
    #[error("erasure database operation failed")]
    Database(#[from] sqlx::Error),
    /// Durable job enqueue failed.
    #[error("erasure job store operation failed")]
    Jobs(#[from] baukit_jobs::StoreError),
    /// The keys that hash subjects and idempotency keys did not load. No lookup ran, so this never
    /// means that a subject is not fenced.
    #[error("erasure hash keys are unavailable")]
    HashKeys(#[from] ManagedKeyError),
    /// Invalid stored response.
    #[error("invalid erasure receipt")]
    Receipt(#[from] serde_json::Error),
    /// Recording the audit entry failed; the erasure rolled back.
    #[error("erasure audit entry failed")]
    Audit(#[from] AuditError),
    /// The operation already failed. It can complete only after an operator requeued its job.
    #[error("erasure operation already failed")]
    OperationFailed,
}
impl ErasureError {
    pub(crate) fn class(&self) -> &'static str {
        match self {
            Self::InvalidKey => "invalid_key",
            Self::Conflict => "conflict",
            Self::ProfileErased => "profile_erased",
            Self::Configuration => "configuration",
            Self::InvalidSubject => "invalid_subject",
            Self::Database(_) => "database",
            Self::Jobs(_) => "job_store",
            Self::HashKeys(_) => "hash_keys",
            Self::Receipt(_) => "receipt",
            Self::Audit(_) => "audit",
            Self::OperationFailed => "operation_failed",
        }
    }

    /// The database error behind this failure when it means that PostgreSQL cannot serve any
    /// request right now. A refused statement of one product is not one.
    fn outage(&self) -> Option<&sqlx::Error> {
        let error = match self {
            Self::Database(error) | Self::Jobs(StoreError::Database(error)) => error,
            Self::HashKeys(ManagedKeyError::Storage(source))
            | Self::Audit(AuditError::Store(source)) => source.downcast_ref()?,
            _ => return None,
        };
        is_outage(error).then_some(error)
    }
}

/// Retry hint for a 503 while PostgreSQL or its pool cannot serve the request.
const DATABASE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// SQLSTATE classes of a server that refuses every statement: connection exceptions, insufficient
/// resources and operator intervention.
const OUTAGE_CLASSES: [&str; 3] = ["08", "53", "57"];
/// `read_only_sql_transaction`, the answer of a former primary after a failover.
const READ_ONLY: &str = "25006";

fn is_outage(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(error) => error.code().is_some_and(|code| {
            code == READ_ONLY || OUTAGE_CLASSES.iter().any(|class| code.starts_with(class))
        }),
        _ => false,
    }
}
impl IntoResponse for ErasureError {
    fn into_response(self) -> Response {
        if let Some(error) = self.outage() {
            tracing::error!(
                class = self.class(),
                error = database_error_without_values(error),
                "erasure store unavailable"
            );
            return ApiError::unavailable(DATABASE_RETRY_AFTER)
                .service_wide()
                .into_response();
        }
        match self {
            Self::InvalidKey => ApiError::new(
                StatusCode::BAD_REQUEST,
                "erasure_idempotency_key_invalid",
                "A valid Idempotency-Key is required",
            )
            .into_response(),
            Self::Conflict => ApiError::new(
                StatusCode::CONFLICT,
                "erasure_idempotency_conflict",
                "The erasure key belongs to another identity",
            )
            .into_response(),
            Self::ProfileErased => ApiError::new(
                StatusCode::UNAUTHORIZED,
                "profile_erased",
                "The profile has been erased",
            )
            .into_response(),
            error => ApiError::internal(error).into_response(),
        }
    }
}
/// Product-owned deletion executed inside the erasure's unit of work.
///
/// Delete every owned database resource, API token, and owned job here. Do not
/// contact external systems or commit the unit of work. `U` is the store's unit of work:
/// [`PgUnitOfWork`] for PostgreSQL, whose [`PgUnitOfWork::connection`] runs the product's SQL.
pub trait ProductErasure<U = PgUnitOfWork>: Send + Sync + 'static {
    /// Deletes the resource graph for one authenticated subject.
    fn erase<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send + 'a;
}

/// Object-safe form of [`ProductErasure`] for a holder that stores
/// `Arc<dyn DynProductErasure>`. Every product erasure implements it.
pub trait DynProductErasure<U = PgUnitOfWork>: Send + Sync + 'static {
    /// Boxed [`ProductErasure::erase`].
    fn erase_boxed<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), sqlx::Error>> + Send + 'a>>;
}

impl<U, T: ProductErasure<U>> DynProductErasure<U> for T {
    fn erase_boxed<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), sqlx::Error>> + Send + 'a>> {
        Box::pin(self.erase(work, subject))
    }
}

impl<U: 'static> ProductErasure<U> for dyn DynProductErasure<U> {
    fn erase<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send + 'a {
        self.erase_boxed(work, subject)
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
