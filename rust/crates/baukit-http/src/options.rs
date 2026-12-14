use std::{fmt, time::Duration};

use axum::http::{HeaderName, HeaderValue};
use baukit_config::HttpConfig;
use baukit_core::DeploymentEnvironment;

use crate::error::is_valid_error_code;

const DEFAULT_BODY_SIZE_LIMIT: usize = 2 * 1024 * 1024;
const DEFAULT_CONCURRENCY_LIMIT: usize = 1_024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_QUEUE_TIMEOUT: Duration = Duration::from_secs(1);

/// Stable error codes for each JSON extractor rejection class.
///
/// [`HttpOptions::with_json_rejection_codes`] replaces the default set.
/// Products still choose route body limits and the text shown to users.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JsonRejectionCodes {
    body_too_large: String,
    content_type: String,
    syntax: String,
    data_shape: String,
}

impl JsonRejectionCodes {
    /// Creates a class-specific code set.
    ///
    /// Each code must be a non-empty snake_case identifier.
    ///
    /// # Errors
    ///
    /// Returns [`HttpOptionsError::InvalidJsonRejectionCode`] when any code is not a
    /// non-empty snake_case identifier.
    pub fn new(
        body_too_large: impl Into<String>,
        content_type: impl Into<String>,
        syntax: impl Into<String>,
        data_shape: impl Into<String>,
    ) -> Result<Self, HttpOptionsError> {
        Ok(Self {
            body_too_large: valid_json_rejection_code(body_too_large.into())?,
            content_type: valid_json_rejection_code(content_type.into())?,
            syntax: valid_json_rejection_code(syntax.into())?,
            data_shape: valid_json_rejection_code(data_shape.into())?,
        })
    }

    /// Returns the code for a body rejected because it is too large.
    #[must_use]
    pub fn body_too_large(&self) -> &str {
        &self.body_too_large
    }

    /// Returns the code for a missing or invalid JSON content type.
    #[must_use]
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// Returns the code for malformed JSON syntax.
    #[must_use]
    pub fn syntax(&self) -> &str {
        &self.syntax
    }

    /// Returns the code for JSON that does not match the target data shape.
    #[must_use]
    pub fn data_shape(&self) -> &str {
        &self.data_shape
    }
}

impl Default for JsonRejectionCodes {
    fn default() -> Self {
        Self {
            body_too_large: "payload_too_large".to_owned(),
            content_type: "unsupported_media_type".to_owned(),
            syntax: "invalid_json".to_owned(),
            data_shape: "validation_failed".to_owned(),
        }
    }
}

/// Whether the HTTP layers add a default `Cache-Control` header to responses.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResponseCachePolicy {
    /// Adds `Cache-Control: private, no-store` to every response that does not
    /// already carry a `Cache-Control` header.
    #[default]
    PrivateNoStore,
    /// Leaves `Cache-Control` entirely to handlers and outer layers.
    HandlerOwned,
}

/// Configuration for the shared HTTP layer stack.
///
/// CORS denies cross-origin access until explicit origins are supplied through
/// [`HttpOptions::with_allowed_origins`]. Wildcard origins are rejected, which
/// also prevents the invalid wildcard-with-credentials combination.
#[derive(Clone, Debug)]
pub struct HttpOptions {
    /// Maximum time allowed for one request, including concurrency queueing.
    pub request_timeout: Duration,
    /// Maximum accepted request body size in bytes.
    pub body_size_limit: usize,
    /// Maximum number of requests processed concurrently.
    pub concurrency_limit: usize,
    pub(crate) queue_timeout: Duration,
    /// Whether browsers may send credentials to explicitly allowed origins.
    pub allow_credentials: bool,
    pub(crate) allowed_origins: Vec<HeaderValue>,
    pub(crate) additional_allowed_headers: Vec<HeaderName>,
    pub(crate) additional_exposed_headers: Vec<HeaderName>,
    pub(crate) response_cache_policy: ResponseCachePolicy,
    pub(crate) json_rejection_codes: JsonRejectionCodes,
    pub(crate) hsts_max_age: Option<Duration>,
}

impl HttpOptions {
    /// Replaces the CORS origin allowlist.
    ///
    /// Each origin must be `https://host[:port]` with no path, query or user
    /// info. `*` and `null` are rejected, and `http://` is accepted only for
    /// `localhost`, `127.0.0.1` and `[::1]`.
    ///
    /// # Errors
    ///
    /// Returns [`HttpOptionsError::WildcardOrigin`] for `*` and
    /// [`HttpOptionsError::InvalidOrigin`] for an origin that is not a valid header value.
    pub fn with_allowed_origins<I, S>(mut self, origins: I) -> Result<Self, HttpOptionsError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.allowed_origins = parse_origins(origins, DeploymentEnvironment::Production)?;
        Ok(self)
    }

    /// Returns the explicit CORS origin allowlist.
    #[must_use]
    pub fn allowed_origins(&self) -> &[HeaderValue] {
        &self.allowed_origins
    }

    /// Adds request headers to the standard CORS allowlist.
    ///
    /// The built-in `Authorization`, `Content-Type`, `If-Match`, `Idempotency-Key`,
    /// `x-request-id`, `X-Baukit-Session`, `traceparent`, and `tracestate` headers remain allowed. Duplicate header
    /// names are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`HttpOptionsError::InvalidHeaderName`] for a name that is not a valid
    /// HTTP header name.
    pub fn with_additional_allowed_headers<I, S>(
        mut self,
        headers: I,
    ) -> Result<Self, HttpOptionsError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        extend_header_names(&mut self.additional_allowed_headers, headers)?;
        Ok(self)
    }

    /// Returns the request headers added to the standard CORS allowlist.
    #[must_use]
    pub fn additional_allowed_headers(&self) -> &[HeaderName] {
        &self.additional_allowed_headers
    }

    /// Adds response headers to the standard CORS exposed set.
    ///
    /// The built-in `x-request-id`, `traceparent`, `tracestate`, `Retry-After`,
    /// `x-baukit-unavailable-scope`, `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset`, `ETag`, and
    /// `Location` headers remain exposed. Duplicate header names are ignored.
    ///
    /// # Errors
    ///
    /// Returns [`HttpOptionsError::InvalidHeaderName`] for a name that is not a valid
    /// HTTP header name.
    pub fn with_additional_exposed_headers<I, S>(
        mut self,
        headers: I,
    ) -> Result<Self, HttpOptionsError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        extend_header_names(&mut self.additional_exposed_headers, headers)?;
        Ok(self)
    }

    /// Returns the response headers added to the standard CORS exposed set.
    #[must_use]
    pub fn additional_exposed_headers(&self) -> &[HeaderName] {
        &self.additional_exposed_headers
    }

    /// Replaces the response cache policy.
    ///
    /// The default is [`ResponseCachePolicy::PrivateNoStore`].
    #[must_use]
    pub const fn with_response_cache_policy(mut self, policy: ResponseCachePolicy) -> Self {
        self.response_cache_policy = policy;
        self
    }

    /// Returns the response cache policy.
    #[must_use]
    pub const fn response_cache_policy(&self) -> ResponseCachePolicy {
        self.response_cache_policy
    }

    /// Replaces the class-specific JSON rejection codes.
    ///
    /// Rejections keep Axum's protocol statuses, including `413 Payload Too
    /// Large`, `415 Unsupported Media Type`, and `422 Unprocessable Entity`.
    #[must_use]
    pub fn with_json_rejection_codes(mut self, codes: JsonRejectionCodes) -> Self {
        self.json_rejection_codes = codes;
        self
    }

    /// Returns the class-specific JSON rejection codes.
    #[must_use]
    pub fn json_rejection_codes(&self) -> &JsonRejectionCodes {
        &self.json_rejection_codes
    }

    /// Bounds how long a request waits for a concurrency permit.
    ///
    /// A request that gets no permit in time is shed with `503 unavailable`,
    /// `Retry-After: 1`, and one `http_requests_shed_total{reason="concurrency"}`
    /// increment. The default is 1 second. Zero sheds as soon as every permit is
    /// taken. The wait still counts against the request timeout.
    #[must_use]
    pub const fn with_queue_timeout(mut self, queue_timeout: Duration) -> Self {
        self.queue_timeout = queue_timeout;
        self
    }

    /// Returns how long a request waits for a concurrency permit.
    #[must_use]
    pub const fn queue_timeout(&self) -> Duration {
        self.queue_timeout
    }

    /// Sends `Strict-Transport-Security: max-age=<seconds>` on every response.
    ///
    /// Off by default. Requests whose `Host` is `localhost`, `*.localhost`,
    /// `127.0.0.1` or `[::1]` never get the header.
    #[must_use]
    pub const fn with_hsts(mut self, max_age: Duration) -> Self {
        self.hsts_max_age = Some(max_age);
        self
    }

    /// Returns the HSTS `max-age`, or `None` when HSTS is off.
    #[must_use]
    pub const fn hsts_max_age(&self) -> Option<Duration> {
        self.hsts_max_age
    }

    /// Builds options from Baukit's standard public-listener configuration.
    ///
    /// Listener address and port are intentionally ignored because they belong
    /// to runtime composition rather than an Axum layer.
    ///
    /// # Errors
    ///
    /// Returns [`HttpOptionsError::WildcardOrigin`] or
    /// [`HttpOptionsError::InvalidOrigin`] for a bad CORS origin, and
    /// `ZeroRequestTimeout`, `ZeroBodySizeLimit` or `ZeroConcurrencyLimit` when the
    /// matching config value is zero.
    pub fn from_config(config: &HttpConfig) -> Result<Self, HttpOptionsError> {
        Self::from_config_in(config, DeploymentEnvironment::Production)
    }

    /// Like [`HttpOptions::from_config`], but `environment` decides whether
    /// non-loopback `http://` origins are allowed: only in
    /// [`DeploymentEnvironment::Local`].
    ///
    /// # Errors
    ///
    /// The same as [`HttpOptions::from_config`].
    pub fn from_config_in(
        config: &HttpConfig,
        environment: DeploymentEnvironment,
    ) -> Result<Self, HttpOptionsError> {
        Self {
            request_timeout: config.request_timeout,
            body_size_limit: config.body_size_limit,
            concurrency_limit: config.concurrency_limit,
            queue_timeout: DEFAULT_QUEUE_TIMEOUT,
            allow_credentials: false,
            allowed_origins: parse_origins(&config.cors_allowed_origins, environment)?,
            additional_allowed_headers: Vec::new(),
            additional_exposed_headers: Vec::new(),
            response_cache_policy: ResponseCachePolicy::default(),
            json_rejection_codes: JsonRejectionCodes::default(),
            hsts_max_age: config.hsts_max_age,
        }
        .validate()
    }

    pub(crate) fn validate(self) -> Result<Self, HttpOptionsError> {
        if self.request_timeout.is_zero() {
            return Err(HttpOptionsError::ZeroRequestTimeout);
        }
        if self.body_size_limit == 0 {
            return Err(HttpOptionsError::ZeroBodySizeLimit);
        }
        if self.concurrency_limit == 0 {
            return Err(HttpOptionsError::ZeroConcurrencyLimit);
        }
        Ok(self)
    }
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            body_size_limit: DEFAULT_BODY_SIZE_LIMIT,
            concurrency_limit: DEFAULT_CONCURRENCY_LIMIT,
            queue_timeout: DEFAULT_QUEUE_TIMEOUT,
            allow_credentials: false,
            allowed_origins: Vec::new(),
            additional_allowed_headers: Vec::new(),
            additional_exposed_headers: Vec::new(),
            response_cache_policy: ResponseCachePolicy::default(),
            json_rejection_codes: JsonRejectionCodes::default(),
            hsts_max_age: None,
        }
    }
}

/// An invalid shared HTTP layer option.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HttpOptionsError {
    /// A CORS origin is not representable as an HTTP header value.
    InvalidOrigin(String),
    /// Wildcard CORS origins are deliberately unsupported.
    WildcardOrigin,
    /// A CORS allowed or exposed header name is invalid.
    InvalidHeaderName(String),
    /// The JSON rejection code is not a snake_case identifier.
    InvalidJsonRejectionCode(String),
    /// Request timeout must be non-zero.
    ZeroRequestTimeout,
    /// Body size limit must be non-zero.
    ZeroBodySizeLimit,
    /// Concurrency limit must be non-zero.
    ZeroConcurrencyLimit,
}

impl fmt::Display for HttpOptionsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOrigin(origin) => write!(formatter, "invalid CORS origin `{origin}`"),
            Self::WildcardOrigin => formatter.write_str(
                "wildcard CORS origins are unsupported; provide explicit allowed origins",
            ),
            Self::InvalidHeaderName(name) => {
                write!(formatter, "invalid CORS header name `{name}`")
            }
            Self::InvalidJsonRejectionCode(code) => write!(
                formatter,
                "invalid JSON rejection error code `{code}`; expected snake_case"
            ),
            Self::ZeroRequestTimeout => formatter.write_str("request timeout must be non-zero"),
            Self::ZeroBodySizeLimit => formatter.write_str("body size limit must be non-zero"),
            Self::ZeroConcurrencyLimit => formatter.write_str("concurrency limit must be non-zero"),
        }
    }
}

impl std::error::Error for HttpOptionsError {}

const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

fn parse_origins<I, S>(
    origins: I,
    environment: DeploymentEnvironment,
) -> Result<Vec<HeaderValue>, HttpOptionsError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    origins
        .into_iter()
        .map(|origin| parse_origin(origin.as_ref(), environment))
        .collect()
}

fn parse_origin(
    origin: &str,
    environment: DeploymentEnvironment,
) -> Result<HeaderValue, HttpOptionsError> {
    if origin == "*" {
        return Err(HttpOptionsError::WildcardOrigin);
    }
    let invalid = || HttpOptionsError::InvalidOrigin(origin.to_owned());
    let (secure, authority) = if let Some(rest) = origin.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(invalid());
    };
    if authority.is_empty() || authority.contains(['/', '?', '#', '@', '\\']) {
        return Err(invalid());
    }
    if !secure && environment != DeploymentEnvironment::Local && !is_loopback(authority) {
        return Err(invalid());
    }
    HeaderValue::from_str(origin).map_err(|_| invalid())
}

fn is_loopback(authority: &str) -> bool {
    LOOPBACK_HOSTS.iter().any(|host| {
        authority
            .strip_prefix(host)
            .is_some_and(|port| port.is_empty() || port.starts_with(':'))
    })
}

fn extend_header_names<I, S>(
    names: &mut Vec<HeaderName>,
    headers: I,
) -> Result<(), HttpOptionsError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for header in headers {
        let header = header.as_ref();
        let parsed = HeaderName::from_bytes(header.as_bytes())
            .map_err(|_| HttpOptionsError::InvalidHeaderName(header.to_owned()))?;
        if !names.contains(&parsed) {
            names.push(parsed);
        }
    }
    Ok(())
}

fn valid_json_rejection_code(code: String) -> Result<String, HttpOptionsError> {
    if is_valid_error_code(&code) {
        Ok(code)
    } else {
        Err(HttpOptionsError::InvalidJsonRejectionCode(code))
    }
}

#[cfg(test)]
mod tests;
