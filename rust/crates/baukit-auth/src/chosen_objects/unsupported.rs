use std::{collections::BTreeMap, fmt};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use baukit_http::ApiError;
use serde_json::{Value, json};

use crate::client_grant::ManageUrl;

/// Error code of a route or tool that is closed to a credential with chosen objects.
pub const SELECTION_UNSUPPORTED_CODE: &str = "selection_unsupported";

/// The user limited the credential to chosen objects, and this request cannot be limited to them.
///
/// Either the route does not filter by the selection, or the permission is not within a type that the
/// user chose. As a response it is `403 selection_unsupported`. It names no object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionUnsupported {
    permissions: Vec<String>,
    manage_url: Option<ManageUrl>,
}

impl SelectionUnsupported {
    pub(crate) const fn new(permissions: Vec<String>, manage_url: Option<ManageUrl>) -> Self {
        Self {
            permissions,
            manage_url,
        }
    }

    #[cfg(feature = "sqlx-postgres")]
    pub(crate) fn with_manage_url(self, manage_url: Option<ManageUrl>) -> Self {
        Self { manage_url, ..self }
    }

    /// Returns the needed permissions that are closed here.
    #[must_use]
    pub fn permissions(&self) -> &[String] {
        &self.permissions
    }

    /// Returns the settings page, if [`GrantCheck`](crate::client_grant::GrantCheck) made the caller.
    #[must_use]
    pub const fn manage_url(&self) -> Option<&ManageUrl> {
        self.manage_url.as_ref()
    }

    /// Returns the denial as the `details` of an error answer: `permissions` and `manageUrl`.
    #[must_use]
    pub fn details(&self) -> BTreeMap<String, Value> {
        let mut details = BTreeMap::from([("permissions".to_owned(), json!(self.permissions))]);
        if let Some(url) = &self.manage_url {
            details.insert("manageUrl".to_owned(), json!(url.as_str()));
        }
        details
    }
}

impl fmt::Display for SelectionUnsupported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "The user limited this connection to chosen objects, and it cannot use {} here.",
            self.permissions.join(", ")
        )
    }
}

impl std::error::Error for SelectionUnsupported {}

impl From<SelectionUnsupported> for ApiError {
    fn from(denial: SelectionUnsupported) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            SELECTION_UNSUPPORTED_CODE,
            denial.to_string(),
        )
        .with_details(denial.details())
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
    }
}

impl IntoResponse for SelectionUnsupported {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}
