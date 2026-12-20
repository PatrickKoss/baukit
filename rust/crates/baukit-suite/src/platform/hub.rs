use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use baukit_auth::client_auth::{ClientAuth, OAuthClient};
use baukit_config::{LiveSecret, Secret, Validate, ValidationError, ValidationErrors};
use baukit_egress::{EgressError, EgressRequest, EgressResponse, GuardedClient};
use baukit_resilience::{Clock, SystemClock};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{sync::Arc, time::Duration};
use url::Url;
use uuid::Uuid;

pub use super::hub_request::HubRequest;
use super::hub_request::Replay;
use super::hub_token::HubCredentials;
pub use super::hub_token::{TOKEN_FAILURE_COOLDOWN, TOKEN_REFRESH_MARGIN};

const CLIENT_ID_PREFIX: &str = "platform-";
const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
const JSON: &str = "application/json";
const ERASURES_SEGMENT: &str = "erasures";
const RECEIPTS_SEGMENT: &str = "receipts";

/// What this product reports to the hub for an erasure it was asked to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErasureReport<'a> {
    /// The product erased the subject's data.
    Completed,
    /// The product could not erase the subject's data. `error_code` names the
    /// reason for the hub's operators.
    Failed { error_code: &'a str },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
enum ErasureReceiptRequest<'a> {
    Completed,
    Failed {
        #[serde(rename = "errorCode")]
        error_code: &'a str,
    },
}
impl<'a> From<ErasureReport<'a>> for ErasureReceiptRequest<'a> {
    fn from(report: ErasureReport<'a>) -> Self {
        match report {
            ErasureReport::Completed => Self::Completed,
            ErasureReport::Failed { error_code } => Self::Failed { error_code },
        }
    }
}

/// The hub's record of one product's erasure report.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ErasureReceipt {
    pub product_id: String,
    /// The hub's state for this product, such as `completed` or `failed`.
    pub state: String,
    pub error_code: Option<String>,
    /// Unix seconds when the hub recorded the report.
    pub reported_at: Option<i64>,
}

/// Service credentials for the hub's `/platform/v1` API. Embed it next to
/// `PlatformConfig`, for example as `platform_client`. Set either `token` or
/// `token_url` with `client_auth`, never both.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HubClientConfig {
    /// Hub API base URL. Requests go to `<api_url>/platform/v1/...`.
    pub api_url: String,
    /// A hub-issued `sbsvc_` platform service token, sent as the bearer on
    /// every request. Each request uses the current value.
    #[serde(skip_serializing)]
    pub token: Option<LiveSecret>,
    /// The hub realm's OAuth token endpoint for client credentials.
    #[serde(deserialize_with = "crate::config::empty_string_as_none")]
    pub token_url: Option<String>,
    /// Defaults to `platform-<product_id>`.
    #[serde(deserialize_with = "crate::config::empty_string_as_none")]
    pub client_id: Option<String>,
    /// How the client authenticates at `token_url`. `none` is refused.
    #[serde(skip_serializing)]
    pub client_auth: Option<ClientAuth>,
}
impl HubClientConfig {
    fn static_token(&self) -> Option<&LiveSecret> {
        self.token
            .as_ref()
            .filter(|token| !token.current().expose().is_empty())
    }
    fn uses_client_credentials(&self) -> bool {
        self.token_url.is_some() || self.client_id.is_some() || self.client_auth.is_some()
    }
}
impl Validate for HubClientConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        if base_url(&self.api_url).is_none() {
            errors.push(ValidationError::new("platform_client.api_url", URL_RULE));
        }
        match (self.static_token(), self.uses_client_credentials()) {
            (Some(_), true) => errors.push(ValidationError::new(
                "platform_client",
                "set either token or the client credentials, not both",
            )),
            (None, false) => errors.push(ValidationError::new(
                "platform_client",
                "requires token or the client credentials",
            )),
            (Some(token), false) => {
                if token.current().expose().chars().any(invalid_token_char) {
                    errors.push(ValidationError::new(
                        "platform_client.token",
                        "must not contain whitespace or control characters",
                    ));
                }
            }
            (None, true) => validate_client_credentials(self, &mut errors),
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
    }
}

const URL_RULE: &str = "must be an HTTP(S) URL without credentials, query or fragment";

fn invalid_token_char(character: char) -> bool {
    character.is_whitespace() || character.is_control()
}

fn validate_client_credentials(config: &HubClientConfig, errors: &mut Vec<ValidationError>) {
    if config.token_url.as_deref().and_then(base_url).is_none() {
        errors.push(ValidationError::new("platform_client.token_url", URL_RULE));
    }
    if config
        .client_id
        .as_deref()
        .is_some_and(|id| id.trim() != id || id.chars().any(char::is_control) || id.is_empty())
    {
        errors.push(ValidationError::new(
            "platform_client.client_id",
            "must not contain whitespace padding or control characters",
        ));
    }
    let fault = match &config.client_auth {
        Some(auth) => auth
            .check_confidential()
            .err()
            .map(|error| error.to_string()),
        None => Some("is required".to_owned()),
    };
    if let Some(fault) = fault {
        errors.push(ValidationError::new("platform_client.client_auth", fault));
    }
}

/// A hub call that did not return a usable response. No variant carries a URL,
/// token or secret.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubError {
    /// Transport failure, timeout, rate limit, or a 408 or 5xx response.
    #[error("hub_unavailable")]
    Unavailable,
    /// The egress breaker is open, the client is saturated, or token requests
    /// are cooling down after a failure. No request was sent.
    #[error("hub_unavailable")]
    CoolingDown { retry_after: Duration },
    /// The token endpoint refused the credentials, they cannot be used, the API returned 401
    /// again with a freshly issued token, or it returned 401 for the static
    /// service token.
    #[error("hub_unauthorized")]
    Unauthorized,
    /// A 2xx response whose body does not match the contract.
    #[error("hub_response_invalid")]
    InvalidResponse,
    /// Any other status, with the Baukit error envelope code when present.
    #[error("hub_rejected")]
    Rejected { status: u16, code: Option<String> },
}

/// Encodes every byte except ASCII alphanumerics and `*-._`, so `|` in a
/// suite subject becomes `%7C`.
const DOT_SEGMENT_CODE: &str = "hub_path_segment_invalid";

/// Percent-encodes one path segment. `None` for `.` and `..`: URL parsers resolve
/// them, encoded or not, as dot segments that would leave `/platform/v1/`.
fn encode_segment(segment: &str) -> Option<String> {
    encode_segment_bytes(segment.as_bytes())
}

fn encode_segment_bytes(segment: &[u8]) -> Option<String> {
    if matches!(segment, b"." | b"..") {
        return None;
    }
    Some(encoded_parts(segment).collect())
}

fn encoded_parts(segment: &[u8]) -> impl Iterator<Item = &str> {
    url::form_urlencoded::byte_serialize(segment).map(|part| if part == "+" { "%20" } else { part })
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorCode,
}
#[derive(Deserialize)]
struct ErrorCode {
    code: String,
}

/// Calls `/platform/v1` with a static service token or a client-credentials
/// token. Clones share the token cache, so one token request serves
/// concurrent callers.
pub struct HubClient<K = SystemClock> {
    product_id: String,
    api_url: Url,
    credentials: HubCredentials<K>,
    client: GuardedClient,
}
impl<K> Clone for HubClient<K> {
    fn clone(&self) -> Self {
        Self {
            product_id: self.product_id.clone(),
            api_url: self.api_url.clone(),
            credentials: self.credentials.clone(),
            client: self.client.clone(),
        }
    }
}
impl HubClient {
    /// The guarded client must capture error bodies through
    /// `EgressOptions::with_error_body_limit`, so hub error codes reach typed errors.
    ///
    /// # Errors
    ///
    /// `ValidationErrors` when `config` is invalid, `product_id` is empty, the client does not
    /// capture error bodies, or the API URL, token URL or client authentication is missing or malformed.
    pub fn new(
        config: &HubClientConfig,
        product_id: &str,
        client: GuardedClient,
    ) -> Result<Self, ValidationErrors> {
        Self::with_clock(config, product_id, client, Arc::new(SystemClock))
    }
}
impl<K: Clock> HubClient<K> {
    /// [`Self::new`] with the clock that drives token expiry and the token
    /// failure cooldown.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::new`].
    pub fn with_clock(
        config: &HubClientConfig,
        product_id: &str,
        client: GuardedClient,
        clock: Arc<K>,
    ) -> Result<Self, ValidationErrors> {
        config.validate()?;
        let invalid =
            |field, message| ValidationErrors::new(vec![ValidationError::new(field, message)]);
        if product_id.is_empty() {
            return Err(invalid("platform.product_id", "is required for hub calls"));
        }
        if client.options().error_body_limit().is_none() {
            return Err(invalid(
                "platform_client.egress",
                "must capture error bodies to read hub error codes",
            ));
        }
        let settings_error = || invalid("platform_client", "invalid hub client settings");
        let api_url = base_url(&config.api_url).ok_or_else(settings_error)?;
        let credentials = match config.static_token() {
            Some(token) => HubCredentials::service_token(token.clone()),
            None => {
                let token_url = config
                    .token_url
                    .as_deref()
                    .and_then(base_url)
                    .ok_or_else(settings_error)?;
                let client_id = config
                    .client_id
                    .clone()
                    .unwrap_or_else(|| format!("{CLIENT_ID_PREFIX}{product_id}"));
                let auth = config.client_auth.clone().ok_or_else(settings_error)?;
                let oauth = OAuthClient::new(client.clone(), client_id, auth)
                    .map_err(|_| settings_error())?;
                HubCredentials::client_credentials(oauth, token_url, clock)
            }
        };
        Ok(Self {
            product_id: product_id.into(),
            api_url,
            credentials,
            client,
        })
    }
    /// The calling product. The hub derives wallets and summaries from it.
    pub fn product_id(&self) -> &str {
        &self.product_id
    }
    /// `GET <api_url>/platform/v1/<segments>`. Each segment is percent-encoded.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::send_json`].
    pub async fn get_json<T: DeserializeOwned>(&self, segments: &[&str]) -> Result<T, HubError> {
        self.send_json(HubRequest::get(segments)).await
    }
    /// `GET <api_url>/platform/v1/<segments>?<query>`. Names and values are
    /// form-encoded in the given order. An empty `query` sends no `?`.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::send_json`].
    pub async fn get_json_with_query<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T, HubError> {
        self.send_json(HubRequest::get_with_query(segments, query))
            .await
    }
    /// [`Self::get_json_with_query`] plus the hub's Lamport clock from the
    /// response's `tracestate` (`baukit=lc:<n>`), for MembershipCache trace
    /// validation. Without the `trace-validation` feature the clock is `None`.
    pub(crate) async fn get_json_traced<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<(T, Option<u64>), HubError> {
        let response = self
            .send(&HubRequest::get_with_query(segments, query))
            .await?;
        let value =
            serde_json::from_slice(response.body()).map_err(|_| HubError::InvalidResponse)?;
        Ok((value, response_trace_clock(response.headers())))
    }
    /// Sends `request` with the service token and decodes the JSON response.
    ///
    /// After a 401 with a client-credentials token, the request is repeated
    /// once with a fresh token only when it is replayable: a GET, a
    /// [`HubRequest::idempotent`] POST, or one with an idempotency key.
    ///
    /// # Errors
    ///
    /// `HubError::Unavailable` on transport failure, timeout, 408, 429 or 5xx. `CoolingDown` when the
    /// egress breaker is open, the client is saturated or token requests cool down after a
    /// failure. `Unauthorized` when the token endpoint refuses the credentials or the API returns
    /// 401 and the request is not replayed or fails again. `Rejected` for other statuses.
    /// `InvalidResponse` when a URL cannot be built, the body is too large or does not decode into
    /// `T`, or the token response is malformed.
    pub async fn send_json<T: DeserializeOwned>(&self, request: HubRequest) -> Result<T, HubError> {
        let response = self.send(&request).await?;
        serde_json::from_slice(response.body()).map_err(|_| HubError::InvalidResponse)
    }
    /// `POST <api_url>/platform/v1/erasures/{erasureId}/receipts` with
    /// `{"state", "errorCode"}`. Tells
    /// the hub that this product finished or failed the erasure it requested.
    /// The hub treats a repeated report of the same erasure as one report, so
    /// a retry after a lost answer is safe, and a client-credentials token is
    /// refreshed once after a 401.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::send_json`]. `Rejected` with status 404 when the
    /// hub does not know the erasure, 403 when it belongs to another product,
    /// and 409 when the hub already finalized it or holds a different report.
    /// `InvalidResponse` when the receipt names another product.
    pub async fn report_erasure(
        &self,
        erasure_id: Uuid,
        report: ErasureReport<'_>,
    ) -> Result<ErasureReceipt, HubError> {
        let id = erasure_id.to_string();
        let request = HubRequest::idempotent(
            &[ERASURES_SEGMENT, &id, RECEIPTS_SEGMENT],
            &ErasureReceiptRequest::from(report),
        )?;
        let receipt: ErasureReceipt = self.send_json(request).await?;
        if receipt.product_id != self.product_id {
            return Err(HubError::InvalidResponse);
        }
        Ok(receipt)
    }
    async fn send(&self, request: &HubRequest) -> Result<EgressResponse, HubError> {
        let egress = self.egress_request(request)?;
        let token = self.credentials.token().await?;
        let result = match self.execute(&egress, authorization(&token)?).await {
            Err(EgressError::Status { status, .. })
                if status == StatusCode::UNAUTHORIZED
                    && request.replay() == Replay::Allowed
                    && self.credentials.refreshes() =>
            {
                let token = self.credentials.refreshed_token(&token).await?;
                self.execute(&egress, authorization(&token)?).await
            }
            result => result,
        };
        result.map_err(|error| classify(&error))
    }
    fn egress_request(&self, request: &HubRequest) -> Result<EgressRequest, HubError> {
        let mut url = self.url(&request.segment_refs())?;
        if !request.query().is_empty() {
            url.query_pairs_mut().extend_pairs(request.query());
        }
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static(JSON));
        if let Some(key) = request.idempotency_key() {
            headers.insert(IDEMPOTENCY_KEY, key.clone());
        }
        let egress = match (request.method() == Method::POST, request.body()) {
            (true, Some(body)) => {
                headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON));
                EgressRequest::post(url).with_body(body.to_vec())
            }
            (true, None) => EgressRequest::post(url),
            (false, _) => EgressRequest::get(url),
        };
        Ok(egress.with_headers(headers))
    }
    async fn execute(
        &self,
        request: &EgressRequest,
        authorization: HeaderValue,
    ) -> Result<EgressResponse, EgressError> {
        let mut headers = request.headers().clone();
        headers.insert(header::AUTHORIZATION, authorization);
        self.client
            .execute(request.clone().with_headers(headers))
            .await
    }
    fn url(&self, segments: &[&str]) -> Result<Url, HubError> {
        let mut url = self.api_url.clone();
        if url.cannot_be_a_base() {
            return Err(HubError::InvalidResponse);
        }
        let mut path = url.path().trim_end_matches('/').to_owned();
        for segment in ["platform", "v1"].iter().chain(segments) {
            path.push('/');
            path.push_str(&encode_segment(segment).ok_or(HubError::Rejected {
                status: 0,
                code: Some(DOT_SEGMENT_CODE.to_owned()),
            })?);
        }
        url.set_path(&path);
        Ok(url)
    }
    #[cfg(test)]
    fn url_with_query(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Url, HubError> {
        self.egress_request(&HubRequest::get_with_query(segments, query))
            .map(|request| request.url().clone())
    }
}

fn authorization(token: &Secret<String>) -> Result<HeaderValue, HubError> {
    let mut value = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| HubError::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

pub(super) fn classify(error: &EgressError) -> HubError {
    match error {
        EgressError::Status { status, body, .. } => {
            if *status == StatusCode::UNAUTHORIZED {
                HubError::Unauthorized
            } else if status.is_server_error()
                || *status == StatusCode::TOO_MANY_REQUESTS
                || *status == StatusCode::REQUEST_TIMEOUT
            {
                HubError::Unavailable
            } else {
                HubError::Rejected {
                    status: status.as_u16(),
                    code: body.as_ref().and_then(|body| {
                        serde_json::from_slice::<ErrorEnvelope>(body.bytes())
                            .ok()
                            .map(|envelope| envelope.error.code)
                    }),
                }
            }
        }
        EgressError::ResponseTooLarge { .. } => HubError::InvalidResponse,
        EgressError::CircuitOpen { .. } | EgressError::Saturated => HubError::CoolingDown {
            retry_after: error
                .retry_class()
                .retry_after()
                .unwrap_or(TOKEN_FAILURE_COOLDOWN),
        },
        _ => HubError::Unavailable,
    }
}

fn base_url(value: &str) -> Option<Url> {
    Url::parse(value).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

#[cfg(feature = "trace-validation")]
fn response_trace_clock(headers: &axum::http::HeaderMap) -> Option<u64> {
    let mut values = headers.get_all("tracestate").iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    value.to_str().ok().and_then(baukit_trace::tracestate_clock)
}

#[cfg(not(feature = "trace-validation"))]
fn response_trace_clock(_: &axum::http::HeaderMap) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> HubClient {
        let config = HubClientConfig {
            api_url: "https://hub.example/api/".into(),
            token: None,
            token_url: Some("https://hub.example/token".into()),
            client_id: None,
            client_auth: Some(ClientAuth::ClientSecretBasic {
                client_secret: LiveSecret::fixed(Secret::new("secret".into())),
            }),
        };
        let guarded = GuardedClient::new(
            "hub",
            baukit_egress::EgressOptions::default()
                .with_error_body_limit(1024)
                .expect("limit"),
        )
        .expect("client");
        HubClient::new(&config, "laufbefund", guarded).expect("hub client")
    }

    fn query_of(query: &[(&str, &str)]) -> Option<String> {
        client()
            .url_with_query(&["organizations", "a/b c", "members"], query)
            .expect("url")
            .query()
            .map(str::to_owned)
    }

    #[test]
    fn open_circuits_and_saturation_cool_down_with_the_breaker_delay() {
        let retry_after = Duration::from_secs(17);
        assert_eq!(
            classify(&EgressError::CircuitOpen { retry_after }),
            HubError::CoolingDown { retry_after }
        );
        assert!(matches!(
            classify(&EgressError::Saturated),
            HubError::CoolingDown { retry_after } if retry_after > Duration::ZERO
        ));
    }

    #[test]
    fn classify_maps_transient_statuses_and_oversized_responses() {
        let status_error = |status| EgressError::Status {
            status,
            class: baukit_http::RetryClass::Permanent,
            body: None,
            headers: Box::new(HeaderMap::new()),
        };
        assert_eq!(
            classify(&status_error(StatusCode::UNAUTHORIZED)),
            HubError::Unauthorized
        );
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::REQUEST_TIMEOUT,
        ] {
            assert_eq!(classify(&status_error(status)), HubError::Unavailable);
        }
        assert_eq!(
            classify(&status_error(StatusCode::BAD_REQUEST)),
            HubError::Rejected {
                status: 400,
                code: None,
            }
        );
        assert_eq!(
            classify(&EgressError::ResponseTooLarge { limit: 1024 }),
            HubError::InvalidResponse
        );
    }

    #[test]
    fn client_id_validation_rejects_empty_padded_and_control_values() {
        let config_with_id = |client_id: Option<&str>| HubClientConfig {
            api_url: "https://hub.example/api/".into(),
            token: None,
            token_url: Some("https://hub.example/token".into()),
            client_id: client_id.map(str::to_owned),
            client_auth: Some(ClientAuth::ClientSecretBasic {
                client_secret: LiveSecret::fixed(Secret::new("secret".into())),
            }),
        };
        assert!(config_with_id(Some("platform-app")).validate().is_ok());
        for invalid in ["", " padded", "padded ", "bad\x07id"] {
            assert!(
                config_with_id(Some(invalid)).validate().is_err(),
                "client_id={invalid:?}"
            );
        }
    }

    #[cfg(feature = "trace-validation")]
    #[test]
    fn response_trace_clock_reads_single_valid_tracestate_header() {
        let empty = HeaderMap::new();
        assert_eq!(response_trace_clock(&empty), None);

        let mut single = HeaderMap::new();
        single.insert("tracestate", HeaderValue::from_static("baukit=lc:7,v=x"));
        assert_eq!(response_trace_clock(&single), Some(7));

        let mut duplicate = HeaderMap::new();
        duplicate.append("tracestate", HeaderValue::from_static("baukit=lc:3"));
        duplicate.append("tracestate", HeaderValue::from_static("baukit=lc:4"));
        assert_eq!(response_trace_clock(&duplicate), None);

        let mut malformed = HeaderMap::new();
        malformed.insert("tracestate", HeaderValue::from_static("baukit=lc:bad"));
        assert_eq!(response_trace_clock(&malformed), None);
    }

    #[cfg(not(feature = "trace-validation"))]
    #[test]
    fn response_trace_clock_is_none_without_trace_validation() {
        let mut single = HeaderMap::new();
        single.insert("tracestate", HeaderValue::from_static("baukit=lc:7"));
        assert_eq!(response_trace_clock(&single), None);
    }

    #[test]
    fn query_values_are_form_encoded_in_order() {
        assert_eq!(
            query_of(&[("product", "laufbefund"), ("cursor", "a+b/c=d&e?f#g%h"),]).as_deref(),
            Some("product=laufbefund&cursor=a%2Bb%2Fc%3Dd%26e%3Ff%23g%25h")
        );
    }

    #[test]
    fn query_encodes_spaces_non_ascii_empty_values_and_names() {
        assert_eq!(
            query_of(&[("q", "Schlüssel bund"), ("empty", ""), ("a&b=c", "1")]).as_deref(),
            Some("q=Schl%C3%BCssel+bund&empty=&a%26b%3Dc=1")
        );
        assert_eq!(
            query_of(&[("product", "x"), ("product", "y")]).as_deref(),
            Some("product=x&product=y")
        );
    }

    #[test]
    fn an_empty_query_keeps_the_get_json_url() {
        let hub = client();
        let segments = ["organizations", "a/b c", "members"];
        let plain = hub.url(&segments).expect("url");
        assert_eq!(hub.url_with_query(&segments, &[]).expect("url"), plain);
        assert_eq!(
            plain.as_str(),
            "https://hub.example/api/platform/v1/organizations/a%2Fb%20c/members"
        );
        assert_eq!(
            hub.url(&["accounts", "suite-dev|alice", "organizations"])
                .expect("url")
                .path(),
            "/api/platform/v1/accounts/suite-dev%7Calice/organizations"
        );
    }

    #[test]
    fn dot_segments_stay_inside_the_platform_api() {
        let hub = client();
        for subject in ["..", "."] {
            assert!(hub.url(&["accounts", subject, "organizations"]).is_err());
        }
        let encoded = hub
            .url(&["accounts", "%2E%2E", "organizations"])
            .expect("url");
        assert_eq!(
            encoded.path(),
            "/api/platform/v1/accounts/%252E%252E/organizations"
        );
    }
}

/// The K-21 property, shared by the Kani proofs and the proptest.
#[cfg(test)]
fn segment_stays_in_its_slot(segment: &[u8]) -> bool {
    let Some(encoded) = encode_segment_bytes(segment) else {
        return true;
    };
    let mut dots = 0_usize;
    let mut only_dots = true;
    let mut escape = [0_u8; 3];
    let mut escape_len = 0;
    for byte in encoded.bytes() {
        if matches!(byte, b'/' | b'?' | b'#' | b'\\') {
            return false;
        }
        if byte == b'%' || escape_len > 0 {
            escape[escape_len] = byte;
            escape_len += 1;
            if escape_len == escape.len() {
                if escape.eq_ignore_ascii_case(b"%2e") {
                    dots += 1;
                } else {
                    only_dots = false;
                }
                escape_len = 0;
            }
        } else if byte == b'.' {
            dots += 1;
        } else {
            only_dots = false;
        }
    }
    !(only_dots && matches!(dots, 1 | 2))
}

#[cfg(test)]
mod segment_tests {
    use super::segment_stays_in_its_slot;
    use proptest::prelude::*;

    fn encoded_byte_stays_in_its_slot(byte: u8, encoded: Option<&str>) -> bool {
        const ENCODED_DOT: &[u8] = b"%2e";
        let Some(part) = encoded.map(str::as_bytes) else {
            return false;
        };
        let forbidden = part
            .iter()
            .any(|encoded| matches!(encoded, b'/' | b'?' | b'#' | b'\\'));
        let dot = part == b"." || part.eq_ignore_ascii_case(ENCODED_DOT);
        !forbidden && dot == (byte == b'.')
    }

    proptest! {
        /// K-21 beyond the Kani bound: up to 16 arbitrary chars.
        /// Guards: baukit_suite::platform::hub::encode_segment_bytes
        /// Mutant: crates/baukit-suite/src/platform/hub.rs: `encoded_parts(segment).collect()` -> `String::from_utf8_lossy(segment).into_owned()`
        #[test]
        fn any_segment_stays_in_its_slot(segment in "([ -~]|\\PC){0,16}") {
            prop_assert!(segment_stays_in_its_slot(segment.as_bytes()));
        }

        #[test]
        fn every_byte_encodes_inside_its_slot(byte in any::<u8>()) {
            let input = [byte];
            let encoded = super::encoded_parts(&input).next();
            prop_assert!(encoded_byte_stays_in_its_slot(byte, encoded));
        }

        #[test]
        fn dot_like_segments_stay_in_their_slot(segment in "[.%2eE]{0,6}") {
            prop_assert!(segment_stays_in_its_slot(segment.as_bytes()));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{encode_segment_bytes, encoded_parts};

    /// Checks the `encoded_parts` of one byte. They map each byte on its own, so a segment stays in
    /// its slot when every byte does and the only dot-only inputs, `.` and `..`, are refused.
    fn encoded_byte_stays_in_its_slot(byte: u8, encoded: Option<&str>) -> bool {
        const ENCODED_DOT: &[u8] = b"%2e";
        let Some(part) = encoded.map(str::as_bytes) else {
            return false;
        };
        let forbidden = part
            .iter()
            .any(|encoded| matches!(encoded, b'/' | b'?' | b'#' | b'\\'));
        let dot = part == b"." || part.eq_ignore_ascii_case(ENCODED_DOT);
        !forbidden && dot == (byte == b'.')
    }

    /// K-21 over every byte string of up to 3 bytes, a superset of every string of up to 3
    /// bytes. The encoder maps bytes one by one, so the proof checks each byte's encoding and
    /// that the dot-only segments are refused. Bounds: 3 bytes, unwind 12.
    /// Guards: baukit_suite::platform::hub::encoded_parts
    /// Guards: baukit_suite::platform::hub::encode_segment_bytes
    /// Mutant: crates/baukit-suite/src/platform/hub.rs: `"%20"` -> `"/"`
    /// Mutant: crates/baukit-suite/src/platform/hub.rs: `b"." | b".."` -> `b"."`
    #[kani::proof]
    #[kani::unwind(12)]
    fn an_encoded_segment_cannot_leave_its_slot() {
        let bytes: [u8; 3] = kani::any();
        for byte in bytes {
            assert!(encoded_byte_stays_in_its_slot(
                byte,
                encoded_parts(&[byte]).next()
            ));
        }
        assert!(encode_segment_bytes(b".").is_none());
        assert!(encode_segment_bytes(b"..").is_none());
        kani::cover!(bytes[0] == b'/');
    }

    /// K-21 for any single `char`, 1 to 4 bytes. Bounds: one char, unwind 12.
    /// Guards: baukit_suite::platform::hub::encoded_parts
    /// Mutant: crates/baukit-suite/src/platform/hub.rs: `"%20"` -> `"/"`
    #[kani::proof]
    #[kani::unwind(12)]
    fn any_single_char_segment_stays_in_its_slot() {
        let c: char = kani::any();
        let mut buffer = [0_u8; 4];
        for byte in c.encode_utf8(&mut buffer).bytes() {
            assert!(encoded_byte_stays_in_its_slot(
                byte,
                encoded_parts(&[byte]).next()
            ));
        }
        kani::cover!(c.len_utf8() == 4);
    }
}
