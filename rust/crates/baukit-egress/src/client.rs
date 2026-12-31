use baukit_core::clock::{Clock as _, SystemClock};
use std::{
    borrow::Cow,
    error::Error as StdError,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header::CONTENT_TYPE};
use baukit_http::{RetryHeaderOptions, classify_http_status_with_options};
use baukit_resilience::{Outcome, deadline};
use baukit_telemetry::MetricLabel;
use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};
use tokio::sync::OwnedSemaphorePermit;
use tracing::{Instrument, Span, field::Empty};
use url::{Host, Url};

use crate::{
    ALLOWED_HOSTS_ENV, AddressPolicy, CassetteTransport, DestinationRejection, EgressError,
    EgressOptions, EgressTransport, ErrorBody, HostAllowlist, HostAllowlistError,
    MAX_ERROR_HEADER_VALUE_BYTES, Resolver, SystemResolver,
    breaker::{Guard, error_outcome, judges_destination, status_outcome},
    capture::CallCapture,
    metrics::{record_duration, record_request},
    named_hosts::{NamedHosts, USER_CHOSEN, withhold_host},
    resolve_destination,
};

const TARGET: &str = "baukit_egress";
pub(crate) const HTTP_SCHEME: &str = "http";
const HTTPS_SCHEME: &str = "https";
/// Below this much time left before the caller's deadline, no request is sent.
const MIN_DEADLINE_REMAINING: Duration = Duration::from_millis(50);

/// What [`GuardedClient::execute`] does with the body of a `2xx` response.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResponseBody {
    /// Read the body up to [`EgressOptions::max_response_bytes`] and fail with
    /// [`EgressError::ResponseTooLarge`] above it.
    #[default]
    Read,
    /// Drop the body unread and return an empty one.
    ///
    /// A webhook receiver's `2xx` then counts as delivered whatever it sends
    /// back. The connection closes instead of returning to the pool.
    Discard,
}

/// An outbound request for a [`GuardedClient`].
///
/// Its `Debug` output names only the method, header names, and body
/// length, so logging a request does not leak a URL secret or a header value.
#[derive(Clone)]
pub struct EgressRequest {
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Vec<u8>,
    response_body: ResponseBody,
}

impl EgressRequest {
    /// Creates a request with no headers and an empty body.
    #[must_use]
    pub fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: Vec::new(),
            response_body: ResponseBody::Read,
        }
    }

    /// Creates a `POST` request.
    #[must_use]
    pub fn post(url: Url) -> Self {
        Self::new(Method::POST, url)
    }

    /// Creates a `GET` request.
    #[must_use]
    pub fn get(url: Url) -> Self {
        Self::new(Method::GET, url)
    }

    /// Replaces the request headers.
    #[must_use]
    pub fn with_headers(mut self, headers: HeaderMap) -> Self {
        self.headers = headers;
        self
    }

    /// Replaces the request body.
    #[must_use]
    pub fn with_body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Sets what happens to the body of a `2xx` response.
    #[must_use]
    pub const fn with_response_body(mut self, response_body: ResponseBody) -> Self {
        self.response_body = response_body;
        self
    }

    /// Returns the request method.
    #[must_use]
    pub const fn method(&self) -> &Method {
        &self.method
    }

    /// Returns the destination URL.
    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.url
    }

    /// Returns the request headers.
    #[must_use]
    pub const fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Returns the request body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Returns what happens to the body of a `2xx` response.
    #[must_use]
    pub const fn response_body(&self) -> ResponseBody {
        self.response_body
    }
}

impl fmt::Debug for EgressRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EgressRequest")
            .field("method", &self.method)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("body_len", &self.body.len())
            .field("response_body", &self.response_body)
            .finish()
    }
}

/// A successful or opted-in redirect response. The body stays within the
/// configured limit, or is dropped under [`ResponseBody::Discard`]. `Debug` shows the status, the
/// header names and the body length.
#[derive(Clone)]
pub struct EgressResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl fmt::Debug for EgressResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EgressResponse")
            .field("status", &self.status)
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl EgressResponse {
    /// Returns the response status.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns the response headers.
    #[must_use]
    pub const fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Returns the response body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Takes the response body.
    #[must_use]
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }
}

/// An HTTP client that reaches only destinations the address policy allows.
///
/// Every new connection resolves the host through the [`Resolver`] port,
/// rejects the lookup when any answer is disallowed, and connects only to the
/// answers it checked. Redirects are never followed, proxies from the
/// environment are ignored, and every request is bounded by the timeouts and
/// the response body limit in [`EgressOptions`]. Plain `http` requires an
/// explicit opt-in through [`AddressPolicy`].
/// Cloning is cheap and shares the connection pools.
///
/// Each `(scheme, host, port)` gets its own circuit breaker and in-flight cap,
/// shared by all clones. The breaker is checked before the lookup, so an open
/// circuit costs no DNS query. Request metrics carry the client's `destination`
/// name, never the host. Spans name a host only when `options` list it, as the
/// crate documentation describes. Inside a request served by `baukit-http`, the timeout is
/// capped by the time left before the request deadline, which is never sent
/// to the destination.
#[derive(Clone)]
pub struct GuardedClient {
    https: reqwest::Client,
    plain_http: Option<reqwest::Client>,
    options: EgressOptions,
    deployment_hosts: Option<HostAllowlist>,
    guard: Guard,
    hosts: NamedHosts,
    transport: EgressTransport,
}

struct Sent {
    response: reqwest::Response,
    slot: OwnedSemaphorePermit,
}

/// The underlying HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error("egress HTTP client could not be built")]
pub struct EgressClientError(#[source] ClientBuildError);

#[derive(Debug, thiserror::Error)]
enum ClientBuildError {
    #[error(transparent)]
    Http(reqwest::Error),
    #[error("{ALLOWED_HOSTS_ENV} is invalid")]
    AllowedHosts(#[source] HostAllowlistError),
    #[cfg(feature = "grpc")]
    #[error("the client identity PEM holds no certificate with its private key")]
    Identity,
}

impl EgressClientError {
    pub(crate) const fn http(error: reqwest::Error) -> Self {
        Self(ClientBuildError::Http(error))
    }

    #[cfg(feature = "grpc")]
    pub(crate) const fn identity() -> Self {
        Self(ClientBuildError::Identity)
    }
}

/// Reads the process-wide allowlist from [`ALLOWED_HOSTS_ENV`].
pub(crate) fn deployment_hosts() -> Result<Option<HostAllowlist>, EgressClientError> {
    HostAllowlist::from_environment()
        .map_err(|error| EgressClientError(ClientBuildError::AllowedHosts(error)))
}

impl GuardedClient {
    /// Builds a client that resolves through the operating system.
    ///
    /// `destination` names what the client calls (`"hub"`, `"expo"`, a
    /// provider name). It is the `destination` metric label, so it must be a
    /// fixed name from code or configuration, never a host or URL.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::with_resolver`].
    pub fn new(
        destination: impl Into<Cow<'static, str>>,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        Self::with_resolver(destination, SystemResolver, options)
    }

    /// Builds a client that resolves through `resolver`.
    ///
    /// # Errors
    ///
    /// Returns [`EgressClientError`] when the underlying HTTP client cannot be built,
    /// for example when the TLS backend fails to initialize, and when
    /// [`ALLOWED_HOSTS_ENV`] is set to an invalid [`HostAllowlist`].
    pub fn with_resolver(
        destination: impl Into<Cow<'static, str>>,
        resolver: impl Resolver,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        let deployment_hosts = deployment_hosts()?;
        let resolver = Arc::new(resolver);
        let https = build_client(Arc::clone(&resolver), &options, Transport::Https)?;
        let plain_http = options
            .policy()
            .allows_plain_http()
            .then(|| build_client(resolver, &options, Transport::PlainHttp))
            .transpose()?;
        let guard = Guard::new(
            MetricLabel::bounded(destination),
            options.circuit_breaker().copied(),
            options.max_in_flight(),
        );
        Ok(Self {
            https,
            plain_http,
            hosts: NamedHosts::register(guard.destination(), &options),
            options,
            deployment_hosts,
            guard,
            transport: EgressTransport::Live,
        })
    }

    /// Sends requests through `transport` instead of the network.
    ///
    /// With [`EgressTransport::Cassette`], every call is answered from the
    /// recordings and a call without a matching recording fails with
    /// [`EgressError::Unrecorded`]; nothing reaches the network.
    #[must_use]
    pub fn with_transport(mut self, transport: EgressTransport) -> Self {
        self.transport = transport;
        self
    }

    /// Returns the destination name used as the metric label.
    #[must_use]
    pub fn destination(&self) -> &str {
        self.guard.destination().as_str()
    }

    /// Returns the options this client was built with.
    #[must_use]
    pub const fn options(&self) -> &EgressOptions {
        &self.options
    }

    /// Sends `request` and reads the response body.
    ///
    /// A status outside `2xx` becomes [`EgressError::Status`], classified by
    /// [`baukit_http::classify_http_status_with_options`]. Its body is read only
    /// when [`EgressOptions::with_error_body_limit`] is enabled. Redirects return
    /// empty bodies when [`EgressOptions::with_redirect_responses`] is enabled.
    /// A `Retry-After` delay above [`EgressOptions::max_retry_after`] is clamped.
    /// `403` is revoked by default. [`EgressOptions::with_forbidden_rate_limit`]
    /// recognizes rate-limit headers on `403`; `401` always stays revoked.
    ///
    /// The in-flight slot is held until the body is buffered.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::execute_stream`] and also while buffering the body:
    /// [`EgressError::Transport`] when a body read fails,
    /// [`EgressError::Timeout`] when it outlasts the request timeout, and
    /// [`EgressError::ResponseTooLarge`] when it exceeds the byte limit.
    ///
    /// Inside a request that `baukit-http` captures, the call and its response
    /// or status error land in the request's cassette.
    pub async fn execute(&self, request: EgressRequest) -> Result<EgressResponse, EgressError> {
        let capture = CallCapture::start(&request);
        let result = self.execute_buffered(request).await;
        if let Some(capture) = capture {
            capture.finish(&result);
        }
        result
    }

    async fn execute_buffered(
        &self,
        request: EgressRequest,
    ) -> Result<EgressResponse, EgressError> {
        let (mut response, _slot) = self.open(request).await?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok(EgressResponse {
            status: response.status(),
            headers: response.headers().clone(),
            body,
        })
    }

    /// Opens a guarded response without buffering its body.
    ///
    /// Uses the same destination checks, DNS pinning and status classification as
    /// [`Self::execute`]. The whole-request timeout includes body reads. Each
    /// chunk counts toward the total byte limit. Dropping the response cancels
    /// the body. [`ResponseBody::Discard`] and opted-in redirects return no body.
    ///
    /// # Errors
    ///
    /// Returns [`EgressError::Destination`] or [`EgressError::BlockedAddress`] when
    /// the URL or its resolved addresses fail the policy, [`EgressError::Resolve`]
    /// when DNS fails or finds nothing, [`EgressError::Timeout`] or
    /// [`EgressError::Transport`] when the request does not complete,
    /// [`EgressError::Status`] for a non-`2xx`, and [`EgressError::ResponseTooLarge`]
    /// when `Content-Length` exceeds the byte limit. Before sending, it returns
    /// [`EgressError::CircuitOpen`] when the destination's breaker is open,
    /// [`EgressError::Saturated`] when its in-flight cap is reached, and
    /// [`EgressError::Timeout`] when less than 50 ms remain before the request deadline.
    ///
    /// The breaker records the outcome when the headers arrive, so body reads
    /// do not count. The in-flight slot is released when this returns; the
    /// body stream does not hold it.
    pub async fn execute_stream(
        &self,
        request: EgressRequest,
    ) -> Result<EgressStreamResponse, EgressError> {
        self.open(request).await.map(|(response, _slot)| response)
    }

    async fn open(
        &self,
        request: EgressRequest,
    ) -> Result<(EgressStreamResponse, Option<OwnedSemaphorePermit>), EgressError> {
        let result = self.open_inner(request).await;
        record_request(
            self.guard.destination(),
            result.as_ref().map(|(response, _)| Some(response.status)),
        );
        result
    }

    async fn open_inner(
        &self,
        request: EgressRequest,
    ) -> Result<(EgressStreamResponse, Option<OwnedSemaphorePermit>), EgressError> {
        let span = request_span(&request.method, &request.url, &self.hosts);
        if let EgressTransport::Cassette(cassette) = &self.transport {
            let replayed = replay(cassette, &request, &self.options, span);
            return replayed.map(|response| (response, None));
        }
        let discard = request.response_body == ResponseBody::Discard;
        let Sent { response, slot } =
            match self.send_headers(request).instrument(span.clone()).await {
                Ok(sent) => sent,
                Err(error) => {
                    record_error(&span, &error);
                    return Err(error);
                }
            };
        let status = response.status();
        let headers = response.headers().clone();
        span.record("http.response.status_code", status.as_u16());
        let response = if discard || status.is_redirection() {
            None
        } else {
            Some(response)
        };
        let limit = self.options.max_response_bytes();
        if response.as_ref().is_some_and(|response| {
            response
                .content_length()
                .is_some_and(|length| length > u64::try_from(limit).unwrap_or(u64::MAX))
        }) {
            let error = EgressError::ResponseTooLarge { limit };
            record_error(&span, &error);
            return Err(error);
        }
        let stream = EgressStreamResponse {
            response,
            recorded: None,
            status,
            headers,
            remaining: limit,
            limit,
            span,
        };
        Ok((stream, Some(slot)))
    }

    async fn send_headers(&self, request: EgressRequest) -> Result<Sent, EgressError> {
        check_destination(&request.url, &self.options, self.deployment_hosts.as_ref())?;
        let client = self.client_for(&request.url)?;
        let (timeout, judged) = request_timeout(&self.options)?;
        let admitted = self.guard.admit(&request.url)?;
        let hidden_host = self.hosts.hidden_host(&request.url);
        let started = SystemClock.instant();
        let sent = client
            .request(request.method, request.url)
            .headers(with_trace_headers(request.headers))
            .body(request.body)
            .timeout(timeout)
            .send()
            .await
            .map_err(|error| withhold_host(send_error(error), hidden_host.as_ref()));
        record_duration(self.guard.destination(), started.elapsed());
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                drop(self.guard.finish(admitted, error_outcome(&error, judged)));
                return Err(error);
            }
        };
        let status = response.status();
        if status.is_success() || (status.is_redirection() && self.options.redirect_responses()) {
            let slot = self.guard.finish(admitted, Outcome::Success);
            return Ok(Sent { response, slot });
        }
        let class = classify_status(status, response.headers(), &self.options);
        let _slot = self.guard.finish(admitted, status_outcome(class));
        let headers = allowlisted_headers(response.headers(), self.options.error_headers());
        let body = match self.options.error_body_limit() {
            Some(limit) => read_error_body(response, limit).await,
            None => None,
        };
        Err(EgressError::Status {
            status,
            class,
            body,
            headers: Box::new(headers),
        })
    }

    fn client_for(&self, url: &Url) -> Result<&reqwest::Client, EgressError> {
        if url.scheme() != HTTP_SCHEME {
            return Ok(&self.https);
        }
        self.plain_http
            .as_ref()
            .ok_or(EgressError::Destination(DestinationRejection::Scheme))
    }
}

/// Opens the span of one call. The host and port stay out unless `hosts` names the host.
pub(crate) fn request_span(method: &Method, url: &Url, hosts: &NamedHosts) -> Span {
    let name = hosts.name(url);
    tracing::info_span!(
        target: TARGET,
        "egress.request",
        http.request.method = %method,
        server.address = name.as_deref().unwrap_or(USER_CHOSEN),
        server.port = name.as_ref().and_then(|_| url.port_or_known_default()),
        http.response.status_code = Empty,
        rpc.grpc.status_code = Empty,
        error.type = Empty,
        otel.kind = "client",
    )
}

/// Checks `url` against both host allowlists and the address policy, before any lookup.
pub(crate) fn check_destination(
    url: &Url,
    options: &EgressOptions,
    deployment_hosts: Option<&HostAllowlist>,
) -> Result<(), EgressError> {
    let listed = [options.host_allowlist(), deployment_hosts]
        .into_iter()
        .flatten()
        .all(|allowlist| allowlist.permits(url));
    if !listed {
        return Err(EgressError::Destination(DestinationRejection::Host));
    }
    validate_destination(url, options.policy())
}

/// The timeout for one request and whether a timeout under it judges the destination.
pub(crate) fn request_timeout(options: &EgressOptions) -> Result<(Duration, bool), EgressError> {
    let own = options.request_timeout();
    let Some(deadline) = deadline::current() else {
        return Ok((own, true));
    };
    let remaining = deadline.remaining(SystemClock.instant());
    if remaining < MIN_DEADLINE_REMAINING {
        return Err(EgressError::Timeout);
    }
    Ok((own.min(remaining), judges_destination(remaining, own)))
}

/// Sets `traceparent` and `tracestate` for the current span, replacing any the caller set.
pub(crate) fn with_trace_headers(mut headers: HeaderMap) -> HeaderMap {
    for (name, value) in baukit_telemetry::current_trace_headers() {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    headers
}

pub(crate) fn allowlisted_headers(source: &HeaderMap, names: &[HeaderName]) -> HeaderMap {
    let mut kept = HeaderMap::new();
    for name in names {
        for value in source.get_all(name) {
            if value.len() <= MAX_ERROR_HEADER_VALUE_BYTES {
                kept.append(name.clone(), value.clone());
            }
        }
    }
    kept
}

/// Checks a destination URL without resolving it.
///
/// The scheme must be `https`, or `http` when the policy allows plain HTTP.
/// The URL must have a host and no credentials or fragment. A host written as
/// an IP address must pass the policy before the client connects.
/// A plain `http` literal must pass
/// [`AddressPolicy::permits_plain_http`]. Host names are checked when they resolve.
///
/// # Errors
///
/// Returns [`EgressError::Destination`] when the URL misses the allowed endpoint,
/// uses a disallowed scheme, carries credentials or a fragment, or has no host,
/// and [`EgressError::BlockedAddress`] when an IP literal fails the policy.
pub fn validate_destination(url: &Url, policy: &AddressPolicy) -> Result<(), EgressError> {
    if let AddressPolicy::OnlyEndpoint(endpoint) = policy
        && !endpoint.matches(url)
    {
        return Err(EgressError::Destination(DestinationRejection::Endpoint));
    }
    let plain_http = url.scheme() == HTTP_SCHEME;
    let scheme_allowed = url.scheme() == HTTPS_SCHEME || (plain_http && policy.allows_plain_http());
    if !scheme_allowed {
        return Err(EgressError::Destination(DestinationRejection::Scheme));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(EgressError::Destination(DestinationRejection::Credentials));
    }
    if url.fragment().is_some() {
        return Err(EgressError::Destination(DestinationRejection::Fragment));
    }
    let literal = match url.host() {
        None => return Err(EgressError::Destination(DestinationRejection::MissingHost)),
        Some(Host::Ipv4(address)) => Some(IpAddr::V4(address)),
        Some(Host::Ipv6(address)) => Some(IpAddr::V6(address)),
        Some(Host::Domain(name)) => name.parse::<IpAddr>().ok(),
    };
    match literal {
        Some(address) if !policy.permits(address) => Err(EgressError::BlockedAddress),
        Some(address) if plain_http && !policy.permits_plain_http(address) => {
            Err(EgressError::Destination(DestinationRejection::Scheme))
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Transport {
    Https,
    PlainHttp,
}

fn build_client<R: Resolver>(
    resolver: Arc<R>,
    options: &EgressOptions,
    transport: Transport,
) -> Result<reqwest::Client, EgressClientError> {
    client_builder(resolver, options, transport)
        .timeout(options.request_timeout())
        .build()
        .map_err(EgressClientError::http)
}

/// Starts a client that dials only checked addresses, without redirects and proxies.
#[expect(
    clippy::disallowed_methods,
    reason = "the guarded client is the one place that builds a raw reqwest client; it pins DNS to checked answers and disables redirects and proxies"
)]
pub(crate) fn client_builder<R: Resolver>(
    resolver: Arc<R>,
    options: &EgressOptions,
    transport: Transport,
) -> reqwest::ClientBuilder {
    let pinned = PinnedResolver {
        resolver,
        policy: options.policy().clone(),
        timeout: options.resolve_timeout(),
        transport,
    };
    reqwest::Client::builder()
        .dns_resolver(Arc::new(pinned))
        .redirect(Policy::none())
        .no_proxy()
        .referer(false)
        .https_only(transport == Transport::Https)
        .connect_timeout(options.connect_timeout())
        .tls_certs_merge(options.extra_root_certificates().iter().cloned())
}

/// Resolves `host` to addresses the policy allows for the scheme.
pub(crate) async fn checked_addresses(
    resolver: &impl Resolver,
    host: &str,
    policy: &AddressPolicy,
    timeout: Duration,
    plain_http: bool,
) -> Result<Vec<IpAddr>, EgressError> {
    let answers = resolve_destination(resolver, host, policy, timeout).await?;
    let plain_http_refused = plain_http
        && !answers
            .iter()
            .all(|address| policy.permits_plain_http(*address));
    if plain_http_refused {
        return Err(EgressError::Destination(DestinationRejection::Scheme));
    }
    Ok(answers)
}

struct PinnedResolver<R> {
    resolver: Arc<R>,
    policy: AddressPolicy,
    timeout: Duration,
    transport: Transport,
}

impl<R: Resolver> Resolve for PinnedResolver<R> {
    fn resolve(&self, name: Name) -> Resolving {
        let resolver = Arc::clone(&self.resolver);
        let policy = self.policy.clone();
        let timeout = self.timeout;
        let transport = self.transport;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let plain_http = transport == Transport::PlainHttp;
            let answers =
                checked_addresses(resolver.as_ref(), &host, &policy, timeout, plain_http).await?;
            let addresses: Addrs = Box::new(
                answers
                    .into_iter()
                    .map(|address| SocketAddr::new(address, 0)),
            );
            Ok(addresses)
        })
    }
}

pub(crate) fn send_error(error: reqwest::Error) -> EgressError {
    if let Some(resolution) = resolution_error(&error) {
        return resolution;
    }
    if error.is_timeout() {
        return EgressError::Timeout;
    }
    EgressError::Transport(Box::new(error.without_url()))
}

fn resolution_error(error: &(dyn StdError + 'static)) -> Option<EgressError> {
    let mut current = Some(error);
    while let Some(error) = current {
        match error.downcast_ref::<EgressError>() {
            Some(EgressError::BlockedAddress) => return Some(EgressError::BlockedAddress),
            Some(EgressError::Timeout) => return Some(EgressError::Timeout),
            Some(EgressError::Destination(rejection)) => {
                return Some(EgressError::Destination(*rejection));
            }
            Some(_) => return Some(EgressError::Resolve),
            None => current = error.source(),
        }
    }
    None
}

pub(crate) fn record_error(span: &Span, error: &EgressError) {
    if let EgressError::Status { status, .. } = error {
        span.record("http.response.status_code", status.as_u16());
    }
    span.record("error.type", error.code());
    tracing::debug!(
        target: TARGET,
        parent: span,
        code = error.code(),
        problem_code = error.error_body().and_then(ErrorBody::problem_code),
        %error,
        "egress request failed"
    );
}

async fn read_error_body(mut response: reqwest::Response, limit: usize) -> Option<ErrorBody> {
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let length = response.content_length();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        let remaining = limit - body.len();
        body.extend(chunk.iter().take(remaining));
        if body.len() == limit {
            let complete = length == u64::try_from(limit).ok();
            return Some(ErrorBody::new(body, !complete, content_type));
        }
    }
    Some(ErrorBody::new(body, false, content_type))
}

/// A live response whose body stays under the client's timeout and byte limit.
///
/// It does not implement `Debug` because responses can contain private content.
/// Redirects returned by [`EgressOptions::with_redirect_responses`] have no body.
pub struct EgressStreamResponse {
    response: Option<reqwest::Response>,
    recorded: Option<Vec<u8>>,
    status: StatusCode,
    headers: HeaderMap,
    remaining: usize,
    limit: usize,
    span: Span,
}

impl EgressStreamResponse {
    /// Returns the response status.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns the response headers.
    #[must_use]
    pub const fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Reads the next body chunk, rejecting bytes above the total response limit.
    ///
    /// Chunk boundaries depend on the transport. After the body ends or a read
    /// fails, further calls return `None`.
    ///
    /// # Errors
    ///
    /// Returns [`EgressError::Transport`] when the read fails,
    /// [`EgressError::Timeout`] when the request timeout passes, and
    /// [`EgressError::ResponseTooLarge`] when the body exceeds the byte limit.
    pub async fn chunk(&mut self) -> Result<Option<Vec<u8>>, EgressError> {
        if let Some(body) = self.recorded.take() {
            return Ok((!body.is_empty()).then_some(body));
        }
        let Some(response) = &mut self.response else {
            return Ok(None);
        };
        let outcome = response
            .chunk()
            .instrument(self.span.clone())
            .await
            .map_err(send_error)
            .and_then(|chunk| match chunk {
                Some(chunk) if chunk.len() > self.remaining => {
                    Err(EgressError::ResponseTooLarge { limit: self.limit })
                }
                Some(chunk) => {
                    self.remaining -= chunk.len();
                    Ok(Some(chunk.to_vec()))
                }
                None => Ok(None),
            });
        if !matches!(outcome, Ok(Some(_))) {
            self.response = None;
        }
        if let Err(error) = &outcome {
            record_error(&self.span, error);
        }
        outcome
    }
}

fn replay(
    cassette: &CassetteTransport,
    request: &EgressRequest,
    options: &EgressOptions,
    span: Span,
) -> Result<EgressStreamResponse, EgressError> {
    let answer = cassette
        .answer(request.method.as_str(), &request.url)
        .map_err(|reason| EgressError::Unrecorded {
            method: request.method.clone(),
            reason,
        })?;
    span.record("http.response.status_code", answer.status.as_u16());
    let limit = options.max_response_bytes();
    if answer.body.len() > limit {
        return Err(EgressError::ResponseTooLarge { limit });
    }
    let redirect = answer.status.is_redirection() && options.redirect_responses();
    if !answer.status.is_success() && !redirect {
        let class = classify_status(answer.status, &answer.headers, options);
        let body = options.error_body_limit().map(|limit| {
            let truncated = answer.body.len() > limit;
            let content_type = answer
                .headers
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let bytes = answer.body.into_iter().take(limit).collect();
            ErrorBody::new(bytes, truncated, content_type)
        });
        let headers = allowlisted_headers(&answer.headers, options.error_headers());
        return Err(EgressError::Status {
            status: answer.status,
            class,
            body,
            headers: Box::new(headers),
        });
    }
    let discard = request.response_body == ResponseBody::Discard || redirect;
    Ok(EgressStreamResponse {
        response: None,
        recorded: (!discard).then_some(answer.body),
        status: answer.status,
        headers: answer.headers,
        remaining: limit,
        limit,
        span,
    })
}

pub(crate) fn classify_status(
    status: StatusCode,
    headers: &HeaderMap,
    options: &EgressOptions,
) -> baukit_http::RetryClass {
    let names: Vec<&str> = options
        .retry_after_headers()
        .iter()
        .map(HeaderName::as_str)
        .collect();
    let mut retry_headers =
        RetryHeaderOptions::new(&names).with_max_retry_after(options.max_retry_after());
    if options.retry_after_first_field() {
        retry_headers = retry_headers.with_first_field();
    }
    if options.forbidden_rate_limit() {
        retry_headers = retry_headers.with_forbidden_rate_limit();
    }
    classify_http_status_with_options(status, headers, retry_headers)
}
