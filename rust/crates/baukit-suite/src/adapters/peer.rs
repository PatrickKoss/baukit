use crate::config::SuiteConfig;
use crate::domain::*;
use crate::ports::*;
use crate::services::link_trace::{CLOCK_HEADER, observe_clock, outgoing_tracestate};
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;
use baukit_egress::{
    AddressPolicy, EgressClientError, EgressError, EgressOptions, EgressRequest, GuardedClient,
    ResponseBody,
};
use reqwest::{
    Method, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};

#[derive(Clone)]
pub struct ReqwestSuitePeerClient {
    client: GuardedClient,
}
impl ReqwestSuitePeerClient {
    /// A client whose telemetry names the peer hosts of `config`.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::new`].
    pub fn from_config(config: &SuiteConfig) -> Result<Self, EgressClientError> {
        let options = config
            .peers
            .values()
            .filter_map(|peer| Url::parse(peer.api_url.as_deref()?).ok())
            .fold(address_options(config.allow_loopback), |options, url| {
                options.with_named_host(&url)
            });
        Self::with_options(options)
    }
    /// A client that knows no peer hosts, so its telemetry shows them as `user-chosen`.
    ///
    /// # Errors
    ///
    /// `EgressClientError` when reqwest cannot build the guarded HTTP client, for example when the
    /// TLS backend fails to initialize.
    pub fn new(allow_loopback: bool) -> Result<Self, EgressClientError> {
        Self::with_options(address_options(allow_loopback))
    }
    fn with_options(options: EgressOptions) -> Result<Self, EgressClientError> {
        Ok(Self {
            client: GuardedClient::new("suite-peer", options)?,
        })
    }
    async fn signed(
        &self,
        peer: &ActivePeer,
        path: &str,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        let mut headers = HeaderMap::new();
        for (key, value) in [
            ("content-type", "application/json".to_owned()),
            (
                "x-suite-signature",
                sign_webhook_hmac_sha256(call.secret, call.timestamp, call.delivery_id, call.body),
            ),
            ("x-suite-timestamp", call.timestamp.to_string()),
            ("x-suite-delivery-id", call.delivery_id.to_owned()),
            ("x-suite-source", call.source_app.to_owned()),
            (
                crate::domain::SUITE_SIGNATURE_V2_HEADER,
                crate::domain::sign_suite_v2(
                    call.secret,
                    call.timestamp,
                    call.delivery_id,
                    call.replay,
                    call.body,
                ),
            ),
        ] {
            headers.insert(
                HeaderName::from_static(key),
                HeaderValue::from_str(&value).map_err(|_| SuitePeerError::InvalidResponse)?,
            );
        }
        if call.replay {
            headers.insert("x-suite-replay", HeaderValue::from_static("1"));
        }
        let request = EgressRequest::new(Method::POST, endpoint(peer, path)?)
            .with_headers(headers)
            .with_body(call.body.to_vec())
            .with_response_body(ResponseBody::Discard);
        match self.client.execute(request).await {
            Ok(response) => Ok(SuitePeerResponse {
                status: response.status().as_u16(),
                retry_after: None,
            }),
            Err(EgressError::Status { status, class, .. }) => Ok(SuitePeerResponse {
                status: status.as_u16(),
                retry_after: class.retry_after(),
            }),
            Err(e) => Err(peer_error(&e)),
        }
    }
}
impl SuitePeerClient for ReqwestSuitePeerClient {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn exchange(
        &self,
        peer: &ActivePeer,
        input: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuitePeerError> {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        if let Some(value) = outgoing_tracestate().and_then(|state| state.parse().ok()) {
            headers.insert("tracestate", value);
        }
        let response = self
            .client
            .execute(
                EgressRequest::new(Method::POST, endpoint(peer, "/suite/links/exchange")?)
                    .with_headers(headers)
                    .with_body(
                        serde_json::to_vec(input).map_err(|_| SuitePeerError::InvalidResponse)?,
                    ),
            )
            .await
            .map_err(|e| peer_error(&e))?;
        if let Some(Ok(clock)) = response.headers().get(CLOCK_HEADER).map(|v| v.to_str()) {
            observe_clock(clock);
        }
        if response.status().as_u16() != 201 {
            return Err(SuitePeerError::InvalidResponse);
        }
        serde_json::from_slice(response.body()).map_err(|_| SuitePeerError::InvalidResponse)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revoke(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        let path = format!("/suite/links/{}/revoke", call.remote_link_id);
        self.signed(peer, &path, call).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn deliver(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> Result<SuitePeerResponse, SuitePeerError> {
        let path = format!("/suite/inbound/{}", call.remote_link_id);
        self.signed(peer, &path, call).await
    }
}
/// Wait before retrying a call the peer's concurrency limit refused.
const SATURATED_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
fn address_options(allow_loopback: bool) -> EgressOptions {
    if allow_loopback {
        EgressOptions::default().with_policy(AddressPolicy::AllowLoopback)
    } else {
        EgressOptions::default()
    }
}
fn endpoint(peer: &ActivePeer, path: &str) -> Result<Url, SuitePeerError> {
    let mut url = Url::parse(&peer.api_url).map_err(|_| SuitePeerError::InvalidResponse)?;
    url.set_path(&format!("{}{}", url.path().trim_end_matches('/'), path));
    Ok(url)
}
fn peer_error(e: &EgressError) -> SuitePeerError {
    match e {
        EgressError::Timeout => SuitePeerError::Timeout,
        EgressError::Resolve => SuitePeerError::Dns,
        EgressError::Status { status, .. } => SuitePeerError::Rejected {
            status: status.as_u16(),
            code: "suite_peer_rejected".to_owned(),
        },
        EgressError::Transport(_) => SuitePeerError::Transport,
        EgressError::CircuitOpen { retry_after } => SuitePeerError::Deferred {
            retry_after: *retry_after,
        },
        EgressError::Saturated => SuitePeerError::Deferred {
            retry_after: e.retry_class().retry_after().unwrap_or(SATURATED_RETRY),
        },
        _ => SuitePeerError::InvalidResponse,
    }
}
