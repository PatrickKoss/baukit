use std::{collections::BTreeMap, error::Error as StdError, fmt, panic::Location, time::Duration};

use axum::{
    Json,
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    http::{
        HeaderMap, HeaderName, HeaderValue, StatusCode,
        header::{RETRY_AFTER, WWW_AUTHENTICATE},
    },
    response::{IntoResponse, Response},
};
use baukit_core::{error_text::error_without_values, pagination::PaginationError};
use serde_json::Value;

use crate::{
    ErrorBody, ErrorEnvelope, X_BAUKIT_UNAVAILABLE_SCOPE, middleware::current_request_id,
    options::JsonRejectionCodes,
};

const SERVICE_SCOPE: &str = "service";
const BEARER_CHALLENGE: HeaderValue = HeaderValue::from_static("Bearer");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JsonRejectionClass {
    BodyTooLarge,
    ContentType,
    Syntax,
    DataShape,
}

impl JsonRejectionClass {
    fn from_rejection(rejection: &JsonRejection) -> Self {
        match rejection {
            JsonRejection::JsonDataError(_) => Self::DataShape,
            JsonRejection::JsonSyntaxError(_) => Self::Syntax,
            JsonRejection::MissingJsonContentType(_) => Self::ContentType,
            JsonRejection::BytesRejection(_) => {
                if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    Self::BodyTooLarge
                } else {
                    Self::Syntax
                }
            }
            _ if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => Self::BodyTooLarge,
            _ if rejection.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE => Self::ContentType,
            _ if rejection.status() == StatusCode::UNPROCESSABLE_ENTITY => Self::DataShape,
            _ => Self::Syntax,
        }
    }
}

/// A safe public API error rendered in Baukit's standard JSON envelope.
///
/// The public code and message must be stable and safe for clients. Attach
/// internal diagnostic errors with [`ApiError::internal`]; the response logs
/// the cause and its source chain once at ERROR in the request span and never
/// serializes it. A `503` always writes one log line, see [`ApiError::with_cause`].
pub struct ApiError {
    status: StatusCode,
    code: String,
    message: String,
    details: BTreeMap<String, Value>,
    headers: Option<Box<HeaderMap>>,
    cause: Option<Box<dyn StdError + Send + Sync>>,
    unavailable_at: Option<&'static Location<'static>>,
}

impl ApiError {
    /// Creates a public API error.
    ///
    /// `code` should be a stable snake_case identifier and `message` must not
    /// contain internal or sensitive information.
    ///
    /// The response to a `503` writes the log line that [`Self::unavailable`] describes.
    ///
    /// # Panics
    ///
    /// Panics if `code` is not a non-empty `snake_case` identifier.
    #[track_caller]
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        let caller = Location::caller();
        let code = code.into();
        assert!(
            is_valid_error_code(&code),
            "API error codes must be non-empty snake_case identifiers"
        );
        Self {
            status,
            code,
            message: message.into(),
            details: BTreeMap::new(),
            headers: None,
            cause: None,
            unavailable_at: (status == StatusCode::SERVICE_UNAVAILABLE).then_some(caller),
        }
    }

    /// Replaces the structured details object.
    #[must_use]
    pub fn with_details(mut self, details: BTreeMap<String, Value>) -> Self {
        self.details = details;
        self
    }

    /// Adds a header to the error response.
    ///
    /// A later call with the same name replaces the previous value. The
    /// request middleware always supplies the final `X-Request-Id` value.
    #[must_use]
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers
            .get_or_insert_with(Default::default)
            .insert(name, value);
        self
    }

    /// Adds a `Retry-After` response header using delta seconds.
    #[must_use]
    pub fn with_retry_after(self, seconds: u64) -> Self {
        self.with_header(RETRY_AFTER, HeaderValue::from(seconds))
    }

    /// Returns a `400 bad_request` error with a safe message.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    /// Returns a `400 validation_failed` error with structured field details.
    pub fn validation(details: BTreeMap<String, Value>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "The request is invalid",
        )
        .with_details(details)
    }

    /// Returns a validation error for one DTO field.
    ///
    /// This is the concise form of [`ApiError::validation`] for the common case
    /// where a product has one field-level semantic or bounds error.
    pub fn validation_field(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::validation(BTreeMap::from([(
            field.into(),
            Value::String(message.into()),
        )]))
    }

    /// Returns a validation error containing multiple DTO field messages.
    ///
    /// Field names are sorted in the serialized details object. If an iterator
    /// contains the same field more than once, the last message wins.
    pub fn validation_fields<K, M, I>(fields: I) -> Self
    where
        K: Into<String>,
        M: Into<String>,
        I: IntoIterator<Item = (K, M)>,
    {
        Self::validation(
            fields
                .into_iter()
                .map(|(field, message)| (field.into(), Value::String(message.into())))
                .collect(),
        )
    }

    /// Returns a `401 unauthorized` error with a safe message and `WWW-Authenticate: Bearer`.
    ///
    /// Replace the challenge with [`Self::with_header`] if the route takes other credentials.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
            .with_header(WWW_AUTHENTICATE, BEARER_CHALLENGE)
    }

    /// Returns the standard `401 unauthenticated` authentication error with
    /// `WWW-Authenticate: Bearer`.
    ///
    /// Replace the challenge with [`Self::with_header`] if you can say more about the credential or
    /// the route takes other credentials.
    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "Authentication is required",
        )
        .with_header(WWW_AUTHENTICATE, BEARER_CHALLENGE)
    }

    /// Returns a `403 forbidden` error with a safe message.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// Returns the standard `403 permission_denied` authorization error.
    pub fn permission_denied() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "permission_denied",
            "Permission denied",
        )
    }

    /// Returns a `404 not_found` error with a safe message.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// Returns a `409 conflict` error with a safe message.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    /// Returns a `405 method_not_allowed` error with a stable safe message.
    pub fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "Method not allowed",
        )
    }

    /// Returns the standard `429 rate_limited` error with a `Retry-After` header.
    ///
    /// Pass the wait the limiter reports. `retry_after` is rounded up to whole
    /// seconds and is at least 1 second.
    pub fn rate_limited(retry_after: Duration) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests",
        )
        .with_retry_after(retry_after_seconds(retry_after))
    }

    /// Returns a `503 unavailable` error with a `Retry-After` header.
    ///
    /// Use it for transient outages, such as a database or upstream that is
    /// down, so clients and proxies can tell them from bugs and back off.
    /// `retry_after` is rounded up to whole seconds and is at least 1 second.
    ///
    /// Clients hold back only the route that answered. When the cause hits every route, add
    /// [`Self::service_wide`].
    ///
    /// The response writes one log line with the source location of the caller. Give it the error
    /// that made the service unavailable with [`Self::with_cause`]. The line is at `error` with a
    /// cause and at `warn` without one.
    #[track_caller]
    #[must_use]
    pub fn unavailable(retry_after: Duration) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "The service is temporarily unavailable",
        )
        .with_retry_after(retry_after_seconds(retry_after))
    }

    /// The answer of [`Self::unavailable`] without its log line, for load that sheds requests by
    /// the thousand and counts them in a metric.
    pub(crate) fn shed(retry_after: Duration) -> Self {
        let mut error = Self::unavailable(retry_after);
        error.unavailable_at = None;
        error
    }

    /// Marks a `503` as an outage of the whole service with [`X_BAUKIT_UNAVAILABLE_SCOPE`].
    ///
    /// `@baukit/api-runtime` then sends nothing to this origin until `Retry-After` has passed. Use it
    /// only where every route fails for the same reason, such as a database that is down.
    #[must_use]
    pub fn service_wide(self) -> Self {
        self.with_header(
            X_BAUKIT_UNAVAILABLE_SCOPE,
            HeaderValue::from_static(SERVICE_SCOPE),
        )
    }

    /// Returns an opaque `500 internal` error and retains its cause for logging.
    pub fn internal(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::internal_without_cause().with_cause(error)
    }

    /// Retains the error behind this answer for the log line of the response.
    ///
    /// The line is at `error` and has the messages of `error` and its sources. The client never sees
    /// them. A database error appears with its SQLSTATE, table and constraint and without the values
    /// of a row, see [`error_without_values`]. Don't log the same error yourself.
    ///
    /// ```
    /// use std::time::Duration;
    /// use baukit_http::ApiError;
    ///
    /// # fn example(error: std::io::Error) -> ApiError {
    /// ApiError::unavailable(Duration::from_secs(5)).with_cause(error)
    /// # }
    /// ```
    #[must_use]
    pub fn with_cause(mut self, error: impl StdError + Send + Sync + 'static) -> Self {
        self.cause = Some(Box::new(error));
        self
    }

    pub(crate) fn timeout() -> Self {
        Self::new(
            StatusCode::GATEWAY_TIMEOUT,
            "request_timeout",
            "The request timed out",
        )
    }

    pub(crate) fn configured_payload_too_large(codes: &JsonRejectionCodes) -> Self {
        Self::body_too_large(codes.body_too_large())
    }

    pub(crate) fn json_rejection(rejection: &JsonRejection, codes: &JsonRejectionCodes) -> Self {
        match JsonRejectionClass::from_rejection(rejection) {
            JsonRejectionClass::BodyTooLarge => Self::body_too_large(codes.body_too_large()),
            JsonRejectionClass::ContentType => Self::new(
                rejection.status(),
                codes.content_type(),
                "The request content type is unsupported",
            ),
            JsonRejectionClass::Syntax => {
                Self::new(rejection.status(), codes.syntax(), "The request is invalid")
                    .with_details(BTreeMap::from([(
                        "body".to_owned(),
                        Value::String("must contain valid JSON".to_owned()),
                    )]))
            }
            JsonRejectionClass::DataShape => Self::new(
                rejection.status(),
                codes.data_shape(),
                "The request is invalid",
            )
            .with_details(BTreeMap::from([(
                "body".to_owned(),
                Value::String("must match the request schema".to_owned()),
            )])),
        }
    }

    fn body_too_large(code: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            code,
            "The request body is too large",
        )
    }

    pub(crate) fn query_rejection() -> Self {
        Self::validation_field("query", "must contain valid query parameters")
    }

    pub(crate) fn internal_without_cause() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "An internal error occurred",
        )
    }

    fn log(&self) {
        let cause = self
            .cause
            .as_deref()
            .map(|cause| error_without_values(cause));
        let retry_after_s = self
            .headers
            .as_ref()
            .and_then(|headers| headers.get(RETRY_AFTER)?.to_str().ok()?.parse::<u64>().ok());
        let code = self.code.as_str();
        match (self.unavailable_at, cause) {
            (Some(caller), Some(error)) => tracing::error!(
                %error,
                code,
                %caller,
                retry_after_s,
                "request answered as unavailable"
            ),
            (Some(caller), None) => tracing::warn!(
                code,
                %caller,
                retry_after_s,
                "request answered as unavailable"
            ),
            (None, Some(error)) => {
                tracing::error!(%error, code, "request failed with an internal error");
            }
            (None, None) => {}
        }
    }

    /// Returns this error's HTTP status.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns this error's stable machine-readable code.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self::json_rejection(&rejection, &JsonRejectionCodes::default())
    }
}

impl From<PathRejection> for ApiError {
    fn from(_rejection: PathRejection) -> Self {
        Self::validation(BTreeMap::from([(
            "path".to_owned(),
            Value::String("must contain valid route parameters".to_owned()),
        )]))
    }
}

impl From<QueryRejection> for ApiError {
    fn from(_rejection: QueryRejection) -> Self {
        Self::query_rejection()
    }
}

impl From<PaginationError> for ApiError {
    fn from(error: PaginationError) -> Self {
        match error {
            PaginationError::InvalidLimit => Self::validation_field("limit", error.to_string()),
            PaginationError::InvalidCursor => Self::validation_field("cursor", error.to_string()),
        }
    }
}

fn retry_after_seconds(retry_after: Duration) -> u64 {
    let rounded_up = retry_after
        .as_secs()
        .saturating_add(u64::from(retry_after.subsec_nanos() > 0));
    rounded_up.max(1)
}

pub(crate) fn is_valid_error_code(code: &str) -> bool {
    !code.is_empty()
        && !code.starts_with('_')
        && !code.ends_with('_')
        && !code.contains("__")
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl fmt::Debug for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiError")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("message", &self.message)
            .field("details", &self.details)
            .field("headers", &self.headers)
            .field("has_cause", &self.cause.is_some())
            .finish()
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ({})", self.message, self.code)
    }
}

impl StdError for ApiError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn StdError + 'static))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let request_id = current_request_id();
        self.log();

        let envelope = ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
                request_id: request_id.to_string(),
                details: self.details,
            },
        };
        let mut response = (self.status, Json(envelope)).into_response();
        if let Some(headers) = self.headers {
            response.headers_mut().extend(*headers);
        }
        response
            .headers_mut()
            .insert(crate::X_REQUEST_ID, request_id.header_value());
        response
    }
}
