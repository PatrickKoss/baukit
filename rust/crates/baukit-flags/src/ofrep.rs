use std::time::Duration;

use baukit_egress::{
    AddressPolicy, AllowedEndpoint, EgressError, EgressOptions, EgressOptionsError, EgressRequest,
    GuardedClient,
};
use http::{HeaderMap, HeaderValue, header::CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::{
    context::EvaluationContext,
    result::{ErrorCode, FlagResult, Reason},
    value::FlagType,
};

/// The egress destination name, used as the `destination` metric label.
pub const OFREP_DESTINATION: &str = "flagd";

const EVALUATE_PATH: [&str; 4] = ["ofrep", "v1", "evaluate", "flags"];
const RESOLVE_TIMEOUT: Duration = Duration::from_millis(250);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const ERROR_BODY_LIMIT: usize = 4096;

/// Evaluates flags against a flagd OFREP endpoint over HTTP.
///
/// Every call goes through a [`GuardedClient`], so a flagd that is down, slow
/// or answers with garbage yields the caller's default with reason
/// [`Reason::Error`] within the request timeout. The client's circuit breaker
/// stops calling a flagd that keeps failing.
pub struct FlagdOfrep {
    client: GuardedClient,
    base: Url,
}

impl std::fmt::Debug for FlagdOfrep {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FlagdOfrep")
            .field("destination", &self.client.destination())
            .finish_non_exhaustive()
    }
}

/// An OFREP adapter that could not be built.
#[derive(Debug, thiserror::Error)]
pub enum FlagdOfrepError {
    /// The base URL cannot carry a path, such as a `data:` URL.
    #[error("flagd base URL cannot be a base for the OFREP path")]
    NotABase,
    /// The base URL is not an allowed operator endpoint.
    #[error("flagd base URL is not an allowed endpoint")]
    Endpoint(#[source] baukit_egress::AllowedEndpointError),
    /// The egress options are invalid.
    #[error("flagd egress options are invalid")]
    Options(#[source] EgressOptionsError),
    /// The egress client could not be built.
    #[error("flagd egress client could not be built")]
    Client(#[source] baukit_egress::EgressClientError),
}

#[derive(Deserialize)]
struct Success {
    value: Value,
    #[serde(default)]
    variant: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default, rename = "errorCode")]
    error_code: Option<String>,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(rename = "errorCode")]
    error_code: String,
}

impl FlagdOfrep {
    /// An adapter for an in-cluster flagd, such as `http://flagd.app.svc:8016`.
    ///
    /// The client may reach exactly the scheme, host and port of `base`, which
    /// may resolve to a private address, and gives up after half a second.
    ///
    /// # Errors
    ///
    /// Returns [`FlagdOfrepError`] when `base` is not an allowed endpoint or
    /// cannot carry a path.
    pub fn in_cluster(base: Url) -> Result<Self, FlagdOfrepError> {
        let endpoint = AllowedEndpoint::from_url(&base).map_err(FlagdOfrepError::Endpoint)?;
        let options = EgressOptions::default()
            .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
            .with_resolve_timeout(RESOLVE_TIMEOUT)
            .and_then(|options| options.with_connect_timeout(CONNECT_TIMEOUT))
            .and_then(|options| options.with_request_timeout(REQUEST_TIMEOUT))
            .map_err(FlagdOfrepError::Options)?;
        Self::new(base, options)
    }

    /// An adapter with the caller's egress options.
    ///
    /// # Errors
    ///
    /// Returns [`FlagdOfrepError`] when `base` cannot carry a path or the
    /// client cannot be built.
    pub fn new(base: Url, options: EgressOptions) -> Result<Self, FlagdOfrepError> {
        if base.cannot_be_a_base() {
            return Err(FlagdOfrepError::NotABase);
        }
        let options = options
            .with_named_host(&base)
            .with_error_body_limit(ERROR_BODY_LIMIT)
            .map_err(FlagdOfrepError::Options)?;
        let client =
            GuardedClient::new(OFREP_DESTINATION, options).map_err(FlagdOfrepError::Client)?;
        Ok(Self { client, base })
    }

    fn evaluate_url(&self, key: &str) -> Result<Url, ErrorCode> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| ErrorCode::General)?
            .pop_if_empty()
            .extend(EVALUATE_PATH)
            .push(key);
        Ok(url)
    }

    pub(crate) async fn resolve<T: FlagType>(
        &self,
        key: &str,
        default: T,
        context: &EvaluationContext,
    ) -> FlagResult<T> {
        let url = match self.evaluate_url(key) {
            Ok(url) => url,
            Err(code) => return FlagResult::failed(key, default, code),
        };
        let body = json!({ "context": context.to_ofrep() }).to_string();
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let request = EgressRequest::post(url)
            .with_headers(headers)
            .with_body(body);
        match self.client.execute(request).await {
            Ok(response) => parse_success(key, default, response.body()),
            Err(error) => FlagResult::failed(key, default, error_code(&error)),
        }
    }
}

fn parse_success<T: FlagType>(key: &str, default: T, body: &[u8]) -> FlagResult<T> {
    let Ok(success) = serde_json::from_slice::<Success>(body) else {
        return FlagResult::failed(key, default, ErrorCode::ParseError);
    };
    if let Some(code) = success.error_code {
        return FlagResult::failed(key, default, ErrorCode::parse(&code));
    }
    let reason = success
        .reason
        .as_deref()
        .map_or(Reason::Unknown, Reason::parse);
    match T::from_json(&success.value) {
        Some(value) => FlagResult::resolved(key, value, success.variant, reason),
        None => FlagResult::failed(key, default, ErrorCode::TypeMismatch),
    }
}

fn error_code(error: &EgressError) -> ErrorCode {
    match error {
        EgressError::Status { body, .. } => body
            .as_ref()
            .and_then(|body| serde_json::from_slice::<Failure>(body.bytes()).ok())
            .map_or(ErrorCode::General, |failure| {
                ErrorCode::parse(&failure.error_code)
            }),
        EgressError::Timeout
        | EgressError::Transport(_)
        | EgressError::Resolve
        | EgressError::CircuitOpen { .. } => ErrorCode::ProviderNotReady,
        _ => ErrorCode::General,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_evaluate_path_under_the_base() -> Result<(), Box<dyn std::error::Error>> {
        let adapter = FlagdOfrep::in_cluster(Url::parse("http://flagd.app.svc:8016/")?)?;
        let url = adapter
            .evaluate_url("new checkout")
            .map_err(|code| code.as_str())?;
        assert_eq!(
            url.as_str(),
            "http://flagd.app.svc:8016/ofrep/v1/evaluate/flags/new%20checkout"
        );
        Ok(())
    }

    #[test]
    fn maps_an_ofrep_answer() {
        let body = br#"{"key":"k","value":"blue","variant":"b","reason":"TARGETING_MATCH"}"#;
        let result = parse_success("k", String::new(), body);
        assert_eq!(result.value, "blue");
        assert_eq!(result.variant.as_deref(), Some("b"));
        assert_eq!(result.reason, Reason::TargetingMatch);
        let mismatch = parse_success("k", false, body);
        assert_eq!(mismatch.error_code, Some(ErrorCode::TypeMismatch));
        let garbage = parse_success("k", 3_i64, b"<html>");
        assert_eq!(
            (garbage.value, garbage.error_code),
            (3, Some(ErrorCode::ParseError))
        );
    }
}
