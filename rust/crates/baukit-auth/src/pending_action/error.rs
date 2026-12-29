use std::{error::Error, fmt, time::Duration};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_http::ApiError;
use serde_json::json;

use super::PendingActionState;
use crate::{client_grant::adapter_error::AdapterError, credential_usage::GrantLimitReached};

/// Error code for an action that was approved, rejected or cancelled before.
pub const ACTION_DECIDED_CODE: &str = "action_decided";
/// Error code for an action whose object changed after the agent asked.
pub const ACTION_OUTDATED_CODE: &str = "action_outdated";
/// Error code for a question that the user rejected in the last 24 hours.
pub const ACTION_REJECTED_CODE: &str = "action_rejected";
/// Error code for an agent that has too many open questions.
pub const TOO_MANY_PENDING_ACTIONS_CODE: &str = "too_many_pending_actions";

const UNAVAILABLE_RETRY_AFTER: Duration = Duration::from_secs(1);

/// Why [`NewPendingAction::new`](super::NewPendingAction::new) refused.
#[derive(Clone, Copy, Debug, Eq, thiserror::Error, PartialEq)]
pub enum NewPendingActionError {
    /// The caller is the user's own session, the service itself or a client without a stored grant.
    #[error("only an API token or a connected client can ask the user")]
    NoCredential,
    /// The API token has no row in `api_tokens`, so an approval could not read it again. See
    /// [`Principal::from_stored_api_token`](crate::Principal::from_stored_api_token).
    #[error("an API token in a table of the product cannot ask the user")]
    OwnTokenTable,
    /// The kind is not 1 to 64 bytes of `a-z`, `0-9` and `._:-`.
    #[error("the kind of an action is 1 to 64 bytes of a-z, 0-9 and ._:-")]
    InvalidKind,
    /// There was no permission, or more than 64.
    #[error("an action needs 1 to 64 permissions")]
    InvalidPermissions,
    /// The payload is above 65536 bytes, or holds a NUL character or a number of extreme size.
    #[error("the request is too large or holds characters that cannot wait for an approval")]
    InvalidPayload,
}

/// A [`PendingActionStore`](super::PendingActionStore) could not complete an operation.
///
/// It keeps the error of the adapter as its source. The display text never includes it.
#[derive(Clone, Debug)]
pub struct PendingActionStoreError(AdapterError);

impl PendingActionStoreError {
    /// Keeps the error of an adapter as the source.
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(AdapterError::new(error))
    }
}

impl fmt::Display for PendingActionStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("pending action store failed")
    }
}

impl Error for PendingActionStoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_source())
    }
}

/// Failure to store, list or decide an action.
///
/// As a response, a refused approval says what the user can do next. A store failure is a 503.
#[derive(Debug, thiserror::Error)]
pub enum PendingActionError {
    /// The action cannot be stored.
    #[error(transparent)]
    Invalid(#[from] NewPendingActionError),
    /// The account has no action with that id.
    #[error("pending action was not found")]
    NotFound,
    /// Somebody decided the action before, it expired, or its connection ended. It is in this state.
    #[error("the action is already {}", .0.as_str())]
    Decided(PendingActionState),
    /// The object changed after the agent asked. The action still waits, and the user can reject it.
    #[error("the object changed after the question")]
    Outdated,
    /// The user rejected the same question of this credential in the last 24 hours. The agent should not
    /// ask again.
    #[error("the user rejected this less than 24 hours ago")]
    Rejected,
    /// The credential already has the most open actions that it may have.
    #[error("too many actions wait for an approval")]
    TooMany,
    /// The caller is no session of the user, or the user or the credential that asked no longer has one
    /// of the permissions. The action still waits.
    #[error("this may no longer be done")]
    PermissionDenied,
    /// The credential that asked reached its daily limit. The action still waits.
    #[error(transparent)]
    LimitReached(GrantLimitReached),
    /// The store failed.
    #[error("pending action storage failed")]
    Storage(#[from] PendingActionStoreError),
}

impl From<PendingActionError> for ApiError {
    fn from(error: PendingActionError) -> Self {
        let text = error.to_string();
        match error {
            PendingActionError::Invalid(NewPendingActionError::InvalidPayload) => {
                Self::bad_request(text)
            }
            PendingActionError::Invalid(NewPendingActionError::NoCredential) => {
                Self::permission_denied()
            }
            PendingActionError::Invalid(error) => Self::internal(error),
            PendingActionError::NotFound => Self::not_found(text),
            PendingActionError::Decided(state) => {
                Self::new(StatusCode::CONFLICT, ACTION_DECIDED_CODE, text)
                    .with_details([("state".to_owned(), json!(state.as_str()))].into())
            }
            PendingActionError::Outdated => {
                Self::new(StatusCode::CONFLICT, ACTION_OUTDATED_CODE, text)
            }
            PendingActionError::Rejected => {
                Self::new(StatusCode::CONFLICT, ACTION_REJECTED_CODE, text)
            }
            PendingActionError::TooMany => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                TOO_MANY_PENDING_ACTIONS_CODE,
                text,
            ),
            PendingActionError::PermissionDenied => Self::permission_denied(),
            PendingActionError::LimitReached(denial) => denial.into(),
            PendingActionError::Storage(error) => {
                Self::unavailable(UNAVAILABLE_RETRY_AFTER).with_cause(error)
            }
        }
    }
}

impl IntoResponse for PendingActionError {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}
