use std::collections::BTreeMap;

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use super::PendingAction;
use crate::access::Caller;

/// Code of the answer to a request that now waits for the user.
pub const APPROVAL_REQUIRED_CODE: &str = "approval_required";

const MESSAGE: &str = "The user has to approve this first. Nothing happened yet. Ask the user to open \
     the settings page, and do not repeat the request.";

/// The answer to an agent whose request now waits for the user: `202 approval_required`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequired {
    /// `approval_required`.
    code: &'static str,
    /// Tells the agent what to do.
    message: &'static str,
    /// Identifies the action. The same request gets the same one while it waits.
    #[schema(value_type = String, format = "uuid")]
    action_id: Uuid,
    /// When the question ends without an answer.
    #[schema(value_type = String, format = DateTime)]
    expires_at: Timestamp,
    /// The settings page on which the user decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    manage_url: Option<String>,
}

impl ApprovalRequired {
    /// Tells `caller` that `action` waits. The settings page is the one of
    /// [`GrantCheck`](crate::client_grant::GrantCheck), if it made the caller. An API token gets it from
    /// [`with_manage_url`](Self::with_manage_url).
    #[must_use]
    pub fn new(action: &PendingAction, caller: &Caller) -> Self {
        Self {
            code: APPROVAL_REQUIRED_CODE,
            message: MESSAGE,
            action_id: action.id,
            expires_at: action.expires_at,
            manage_url: caller.manage_url().map(|url| url.as_str().to_owned()),
        }
    }

    /// Sends the user to `manage_url`.
    #[must_use]
    pub fn with_manage_url(mut self, manage_url: &crate::client_grant::ManageUrl) -> Self {
        self.manage_url = Some(manage_url.as_str().to_owned());
        self
    }

    /// Returns the text for the agent.
    #[must_use]
    pub const fn message(&self) -> &'static str {
        self.message
    }

    /// Returns the settings page on which the user decides.
    #[must_use]
    pub fn manage_url(&self) -> Option<&str> {
        self.manage_url.as_deref()
    }

    /// Returns the id of the action.
    #[must_use]
    pub const fn action_id(&self) -> Uuid {
        self.action_id
    }

    /// Returns `actionId`, `expiresAt` and `manageUrl`, for an answer that is no HTTP response.
    #[must_use]
    pub fn details(&self) -> BTreeMap<String, Value> {
        let mut details = BTreeMap::from([
            ("actionId".to_owned(), json!(self.action_id)),
            ("expiresAt".to_owned(), json!(self.expires_at)),
        ]);
        if let Some(url) = &self.manage_url {
            details.insert("manageUrl".to_owned(), json!(url));
        }
        details
    }
}

impl IntoResponse for ApprovalRequired {
    fn into_response(self) -> Response {
        let no_store = [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
        (StatusCode::ACCEPTED, no_store, Json(self)).into_response()
    }
}
