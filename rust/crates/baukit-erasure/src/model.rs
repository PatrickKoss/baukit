//! The receipts, states and errors every erasure store shares, and the product callback.

use std::{
    error::Error,
    future::{Future, ready},
    iter::successors,
    pin::Pin,
    time::Duration,
};

use axum::{
    http::{HeaderValue, StatusCode, header::WWW_AUTHENTICATE},
    response::{IntoResponse, Response},
};
use baukit_audit::AuditError;
use baukit_credential_vault::managed::ManagedKeyError;
use baukit_http::ApiError;
use baukit_jobs::{StoreError, database_error_without_values, is_database_outage};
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
    /// This session cannot start another operation or recreate its profile after erasure.
    #[error("profile erased")]
    ProfileErased,
    /// A fenced write began outside [`crate::with_write_fence`] and [`crate::with_system_writes`].
    /// No statement ran. The route sits outside the account layers, or the write moved to another
    /// task.
    #[error("fenced write outside a write fence")]
    NoWriteFence,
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
    /// [`ProductErasure::further_subjects`] named a subject that it did not name before the
    /// subjects were locked. The erasure rolled back, and the same request can run again.
    #[error("the subjects of the erasure changed while it waited for their locks")]
    SubjectsChanged,
}
impl ErasureError {
    pub(crate) fn class(&self) -> &'static str {
        match self {
            Self::InvalidKey => "invalid_key",
            Self::ProfileErased => "profile_erased",
            Self::NoWriteFence => "no_write_fence",
            Self::Configuration => "configuration",
            Self::InvalidSubject => "invalid_subject",
            Self::Database(_) => "database",
            Self::Jobs(_) => "job_store",
            Self::HashKeys(_) => "hash_keys",
            Self::Receipt(_) => "receipt",
            Self::Audit(_) => "audit",
            Self::OperationFailed => "operation_failed",
            Self::SubjectsChanged => "subjects_changed",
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
        is_database_outage(error).then_some(error)
    }
}

/// Retry hint for a 503 while PostgreSQL or its pool cannot serve the request.
const DATABASE_RETRY_AFTER: Duration = Duration::from_secs(5);
/// Retry hint after another transaction changed the subjects of an erasure. It has committed.
const SUBJECTS_RETRY_AFTER: Duration = Duration::from_secs(1);

/// The token is genuine, so the challenge says why no token of this session works.
const ERASED_CHALLENGE: HeaderValue = HeaderValue::from_static(
    "Bearer error=\"invalid_token\", error_description=\"profile erased\"",
);

impl From<ErasureError> for ApiError {
    fn from(error: ErasureError) -> Self {
        if let Some(cause) = error.outage() {
            tracing::error!(
                class = error.class(),
                error = database_error_without_values(cause),
                "erasure store unavailable"
            );
            return Self::unavailable(DATABASE_RETRY_AFTER).service_wide();
        }
        match error {
            ErasureError::InvalidKey => Self::new(
                StatusCode::BAD_REQUEST,
                "erasure_idempotency_key_invalid",
                "A valid Idempotency-Key is required",
            ),
            ErasureError::ProfileErased => Self::new(
                StatusCode::UNAUTHORIZED,
                "profile_erased",
                "The profile has been erased",
            )
            .with_header(WWW_AUTHENTICATE, ERASED_CHALLENGE),
            ErasureError::SubjectsChanged => Self::unavailable(SUBJECTS_RETRY_AFTER),
            error => Self::internal(error),
        }
    }
}

/// Whether `error` or one of its sources is [`ErasureError::ProfileErased`].
///
/// A store that writes behind the fence, such as an API token store with
/// [`FeedAuditEvents`](crate::FeedAuditEvents), wraps the refusal in its own error. A route that
/// maps the error of such a store asks this first and answers with
/// `ApiError::from(ErasureError::ProfileErased)`. Without it a session of an erased profile gets the
/// answer for a broken store, and the client tries again.
#[must_use]
pub fn is_profile_erased(error: &(dyn Error + 'static)) -> bool {
    successors(Some(error), |link| (*link).source())
        .any(|link| matches!(link.downcast_ref(), Some(ErasureError::ProfileErased)))
}

impl IntoResponse for ErasureError {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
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

    /// Names the other authentication subjects of the same account, for example a linked login.
    /// The service locks them together with `subject` before [`Self::erase`] and fences them in
    /// the same unit of work, so none of their sessions can bring the profile back. It writes no
    /// receipt, no audit entry and no identity deletion job for them.
    ///
    /// Read them without a row lock and without a write. The service calls this again under the
    /// subject locks and returns [`ErasureError::SubjectsChanged`] when a new one appeared. Link
    /// a subject in a guarded write of the account's subject, so that the erasure sees it.
    ///
    /// An erasure that wraps another one has to pass this call on.
    fn further_subjects<'a>(
        &'a self,
        _work: &'a mut U,
        _subject: &'a str,
    ) -> impl Future<Output = Result<Vec<String>, sqlx::Error>> + Send + 'a {
        ready(Ok(Vec::new()))
    }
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
    /// Boxed [`ProductErasure::further_subjects`].
    fn further_subjects_boxed<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, sqlx::Error>> + Send + 'a>>;
}

impl<U, T: ProductErasure<U>> DynProductErasure<U> for T {
    fn erase_boxed<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), sqlx::Error>> + Send + 'a>> {
        Box::pin(self.erase(work, subject))
    }
    fn further_subjects_boxed<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<String>, sqlx::Error>> + Send + 'a>> {
        Box::pin(self.further_subjects(work, subject))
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
    fn further_subjects<'a>(
        &'a self,
        work: &'a mut U,
        subject: &'a str,
    ) -> impl Future<Output = Result<Vec<String>, sqlx::Error>> + Send + 'a {
        self.further_subjects_boxed(work, subject)
    }
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
