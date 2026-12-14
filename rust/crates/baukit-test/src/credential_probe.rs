//! Scripted HTTP responses and conformance checks for credential probes.

use std::{
    collections::{BTreeMap, VecDeque},
    fmt, io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Response, StatusCode},
};
use baukit_integrations::{
    CredentialProbe, CredentialProbeError, CredentialProbeResult,
    MAX_CREDENTIAL_PROBE_RESPONSE_BYTES,
};
use tokio::{net::TcpListener, task::JoinHandle};
use tracing::{
    Subscriber,
    instrument::WithSubscriber as _,
    span::{Attributes, Id},
};
use tracing_subscriber::{Registry, layer::Context, prelude::*};

const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(37);
const ANSWERED_CASE_TIMEOUT: Duration = Duration::from_secs(30);
const TIMEOUT_CASE_TIMEOUTS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(16),
];
const ANSWERED_CASES: usize = 8;
const DEADLINE_GRACE: Duration = Duration::from_secs(2);
const EGRESS_SPAN: &str = "egress.request";
const PRIVATE_PROVIDER_TEXT: &str = "private-provider-response credential-probe-secret";

/// One raw HTTP response queued on [`ScriptedCredentialProbeHttp`].
///
/// The type omits `Debug` so a failed test does not print its provider body.
pub struct ScriptedCredentialProbeResponse {
    outcome: ScriptedOutcome,
}

#[derive(Clone)]
enum ScriptedOutcome {
    Reply {
        status: u16,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
        streamed: bool,
    },
    Pending,
}

impl ScriptedCredentialProbeResponse {
    /// Creates an HTTP response with `status` and `body`.
    #[must_use]
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            outcome: ScriptedOutcome::Reply {
                status,
                headers: BTreeMap::new(),
                body: body.into(),
                streamed: false,
            },
        }
    }

    /// Creates a successful HTTP response.
    #[must_use]
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::new(StatusCode::OK.as_u16(), body)
    }

    /// Adds one response header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if let ScriptedOutcome::Reply { headers, .. } = &mut self.outcome {
            headers.insert(name.into(), value.into());
        }
        self
    }

    /// Streams the body without a `Content-Length` header.
    #[must_use]
    pub fn streamed(mut self) -> Self {
        if let ScriptedOutcome::Reply { streamed, .. } = &mut self.outcome {
            *streamed = true;
        }
        self
    }

    /// Creates a response that never completes.
    ///
    /// The probe adapter must enforce the timeout it was built with. The conformance
    /// runner stops waiting two seconds after it and reports a violation.
    #[must_use]
    pub const fn pending() -> Self {
        Self {
            outcome: ScriptedOutcome::Pending,
        }
    }
}

#[derive(Clone)]
struct ScriptedState {
    responses: Arc<Mutex<VecDeque<ScriptedCredentialProbeResponse>>>,
    calls: Arc<AtomicUsize>,
}

/// A loopback HTTP server that returns queued responses in request order.
///
/// The server records only a call count. It discards request paths, headers,
/// bodies, and credentials so fixture diagnostics cannot expose them.
pub struct ScriptedCredentialProbeHttp {
    origin: String,
    state: ScriptedState,
    task: JoinHandle<io::Result<()>>,
}

impl ScriptedCredentialProbeHttp {
    /// Starts a scripted server on an ephemeral loopback port.
    ///
    /// # Errors
    ///
    /// Returns an [`io::Error`] when the loopback listener cannot bind or report its
    /// address.
    pub async fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let state = ScriptedState {
            responses: Arc::new(Mutex::new(VecDeque::new())),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let router = Router::new()
            .fallback(scripted_response)
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self {
            origin: format!("http://{address}"),
            state,
            task,
        })
    }

    /// Returns the loopback origin used to configure the adapter under test.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Queues one response for the next request.
    pub fn push_response(&self, response: ScriptedCredentialProbeResponse) {
        self.state
            .responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(response);
    }

    /// Returns the number of requests received without retaining request data.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.state.calls.load(Ordering::SeqCst)
    }
}

impl Drop for ScriptedCredentialProbeHttp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn scripted_response(State(state): State<ScriptedState>) -> Response<Body> {
    state.calls.fetch_add(1, Ordering::SeqCst);
    let response = state
        .responses
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop_front();
    match response.map(|response| response.outcome) {
        Some(ScriptedOutcome::Reply {
            status,
            headers,
            body,
            streamed,
        }) => build_response(status, headers, body, streamed),
        Some(ScriptedOutcome::Pending) => std::future::pending().await,
        None => build_response(
            StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
            BTreeMap::new(),
            Vec::new(),
            false,
        ),
    }
}

fn build_response(
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    streamed: bool,
) -> Response<Body> {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let body = if streamed {
        Body::from_stream(Body::from(body).into_data_stream())
    } else {
        Body::from(body)
    };
    builder.body(body).unwrap_or_else(|_| {
        Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::empty())
            .expect("static response is valid")
    })
}

/// Provider-authored raw responses used by the credential-probe check.
///
/// Start with [`new`](Self::new), then replace any response whose provider has
/// a different wire shape. The conformance runner never branches on a provider.
pub struct CredentialProbeConformanceCases {
    healthy: ScriptedCredentialProbeResponse,
    expected_external_account_id: String,
    revoked: ScriptedCredentialProbeResponse,
    missing_scope: ScriptedCredentialProbeResponse,
    rate_limited: ScriptedCredentialProbeResponse,
    rate_limited_without_hint: ScriptedCredentialProbeResponse,
    unavailable: ScriptedCredentialProbeResponse,
    invalid_data: ScriptedCredentialProbeResponse,
    oversized: ScriptedCredentialProbeResponse,
    timeout: ScriptedCredentialProbeResponse,
    expected_retry_after: Duration,
}

impl CredentialProbeConformanceCases {
    /// Creates cases with common HTTP statuses and caller-supplied success data.
    ///
    /// Replace the missing-scope response when a provider reports missing
    /// access in a successful response header or body. Replace invalid data
    /// when the adapter accepts the default private-text body as valid.
    #[must_use]
    pub fn new(
        healthy: ScriptedCredentialProbeResponse,
        expected_external_account_id: impl Into<String>,
    ) -> Self {
        Self {
            healthy,
            expected_external_account_id: expected_external_account_id.into(),
            revoked: private_response(StatusCode::UNAUTHORIZED),
            missing_scope: private_response(StatusCode::FORBIDDEN),
            rate_limited: private_response(StatusCode::TOO_MANY_REQUESTS)
                .with_header("retry-after", DEFAULT_RETRY_AFTER.as_secs().to_string()),
            rate_limited_without_hint: private_response(StatusCode::TOO_MANY_REQUESTS),
            unavailable: private_response(StatusCode::SERVICE_UNAVAILABLE),
            invalid_data: ScriptedCredentialProbeResponse::ok(PRIVATE_PROVIDER_TEXT),
            oversized: ScriptedCredentialProbeResponse::ok(vec![
                b'x';
                MAX_CREDENTIAL_PROBE_RESPONSE_BYTES
                    + 1
            ])
            .streamed(),
            timeout: ScriptedCredentialProbeResponse::pending(),
            expected_retry_after: DEFAULT_RETRY_AFTER,
        }
    }

    /// Replaces the response expected to map to a revoked credential.
    #[must_use]
    pub fn with_revoked_response(mut self, response: ScriptedCredentialProbeResponse) -> Self {
        self.revoked = response;
        self
    }

    /// Replaces the response expected to map to missing required access.
    #[must_use]
    pub fn with_missing_scope_response(
        mut self,
        response: ScriptedCredentialProbeResponse,
    ) -> Self {
        self.missing_scope = response;
        self
    }

    /// Replaces the rate-limit response and its expected retry delay.
    #[must_use]
    pub fn with_rate_limited_response(
        mut self,
        response: ScriptedCredentialProbeResponse,
        expected_retry_after: Duration,
    ) -> Self {
        self.rate_limited = response;
        self.expected_retry_after = expected_retry_after;
        self
    }

    /// Replaces the rate-limit response that contains no usable retry hint.
    #[must_use]
    pub fn with_rate_limited_without_hint_response(
        mut self,
        response: ScriptedCredentialProbeResponse,
    ) -> Self {
        self.rate_limited_without_hint = response;
        self
    }

    /// Replaces the response expected to map to provider unavailability.
    #[must_use]
    pub fn with_unavailable_response(mut self, response: ScriptedCredentialProbeResponse) -> Self {
        self.unavailable = response;
        self
    }

    /// Replaces the malformed or otherwise invalid response.
    #[must_use]
    pub fn with_invalid_data_response(mut self, response: ScriptedCredentialProbeResponse) -> Self {
        self.invalid_data = response;
        self
    }

    /// Replaces the response that exceeds the adapter's read bound.
    #[must_use]
    pub fn with_oversized_response(mut self, response: ScriptedCredentialProbeResponse) -> Self {
        self.oversized = response;
        self
    }

    /// Replaces the response used to prove the adapter's finite timeout.
    #[must_use]
    pub fn with_timeout_response(mut self, response: ScriptedCredentialProbeResponse) -> Self {
        self.timeout = response;
        self
    }
}

fn private_response(status: StatusCode) -> ScriptedCredentialProbeResponse {
    ScriptedCredentialProbeResponse::new(status.as_u16(), PRIVATE_PROVIDER_TEXT)
}

/// Violations found while exercising a credential-probe adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialProbeConformanceError {
    violations: Vec<String>,
}

impl CredentialProbeConformanceError {
    /// Returns violations in probe-case order.
    #[must_use]
    pub fn violations(&self) -> &[String] {
        &self.violations
    }
}

impl fmt::Display for CredentialProbeConformanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "credential-probe conformance failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CredentialProbeConformanceError {}

/// Checks one product adapter against the credential-probe outcome contract.
///
/// `make_probe` receives the scripted server origin and the request timeout. Configure a
/// fresh adapter to call any path below that origin with exactly that timeout. It is long
/// for the cases that get a response, so a loaded machine does not turn one into a timeout,
/// and short for the case that gets none.
/// The supplied cases retain all provider headers and response parsing in the
/// product test. Each case also requires the probe to open an
/// `egress.request` span, which `baukit_egress::GuardedClient` does.
///
/// # Errors
///
/// Returns [`CredentialProbeConformanceError`] with one violation per case the
/// probe classified wrongly, or a fixture violation when the scripted server
/// cannot start.
pub async fn check_credential_probe_conformance<MakeProbe, Probe>(
    cases: CredentialProbeConformanceCases,
    mut make_probe: MakeProbe,
) -> Result<(), CredentialProbeConformanceError>
where
    MakeProbe: FnMut(&str, Duration) -> Probe,
    Probe: CredentialProbe,
{
    let server = ScriptedCredentialProbeHttp::start()
        .await
        .map_err(|_| fixture_failure("could not start scripted HTTP server"))?;
    let mut violations = Vec::new();
    let timeout = cases.timeout.outcome.clone();

    let probe = make_probe(server.origin(), ANSWERED_CASE_TIMEOUT);
    check_answered_cases(&server, &probe, cases, &mut violations).await;
    if server.calls() != ANSWERED_CASES {
        violations.push(format!(
            "scripted HTTP server received {} calls; expected {ANSWERED_CASES}",
            server.calls()
        ));
    }
    check_timeout(&server, make_probe, &timeout, &mut violations).await;
    finish(violations)
}

/// Panics when a credential-probe adapter violates the contract.
///
/// # Panics
///
/// Panics with every conformance violation or fixture failure.
pub async fn assert_credential_probe_conformance<MakeProbe, Probe>(
    cases: CredentialProbeConformanceCases,
    make_probe: MakeProbe,
) where
    MakeProbe: FnMut(&str, Duration) -> Probe,
    Probe: CredentialProbe,
{
    if let Err(error) = check_credential_probe_conformance(cases, make_probe).await {
        panic!("{error}");
    }
}

/// Gives the probe a longer timeout until its request reaches the server, because a short
/// one can end before the connection stands.
async fn check_timeout<MakeProbe, Probe>(
    server: &ScriptedCredentialProbeHttp,
    mut make_probe: MakeProbe,
    outcome: &ScriptedOutcome,
    violations: &mut Vec<String>,
) where
    MakeProbe: FnMut(&str, Duration) -> Probe,
    Probe: CredentialProbe,
{
    let calls_before = server.calls();
    for (attempt, timeout) in (1..).zip(TIMEOUT_CASE_TIMEOUTS) {
        let probe = make_probe(server.origin(), timeout);
        let response = ScriptedCredentialProbeResponse {
            outcome: outcome.clone(),
        };
        let expected = CredentialProbeError::Timeout;
        check_failure(
            server, &probe, "timeout", timeout, response, expected, violations,
        )
        .await;
        let calls = server.calls() - calls_before;
        if calls > attempt {
            violations.push(format!(
                "timeout sent {calls} requests in {attempt} probe calls; expected one each"
            ));
        }
        if calls > 0 || !violations.is_empty() {
            return;
        }
    }
    violations.push("timeout request never reached the scripted HTTP server".into());
}

async fn check_healthy<Probe: CredentialProbe>(
    server: &ScriptedCredentialProbeHttp,
    probe: &Probe,
    response: ScriptedCredentialProbeResponse,
    expected_external_account_id: &str,
    violations: &mut Vec<String>,
) {
    server.push_response(response);
    let (result, traced) = invoke(probe, ANSWERED_CASE_TIMEOUT).await;
    require_egress_span("healthy response", traced, violations);
    match result {
        Some(Ok(success)) => {
            if success.external_account_id.as_str() != expected_external_account_id {
                violations.push("healthy response returned a different external account ID".into());
            }
            if success.health() != baukit_integrations::ConnectionHealth::Healthy {
                violations.push("healthy response did not return healthy connection state".into());
            }
        }
        Some(Err(error)) => violations.push(format!(
            "healthy response returned failure class {}",
            error.code()
        )),
        None => violations.push("healthy response exceeded the conformance deadline".into()),
    }
}

async fn check_answered_cases<Probe: CredentialProbe>(
    server: &ScriptedCredentialProbeHttp,
    probe: &Probe,
    cases: CredentialProbeConformanceCases,
    violations: &mut Vec<String>,
) {
    check_healthy(
        server,
        probe,
        cases.healthy,
        &cases.expected_external_account_id,
        violations,
    )
    .await;
    let failures = [
        ("revoked", cases.revoked, CredentialProbeError::Revoked),
        (
            "missing scope",
            cases.missing_scope,
            CredentialProbeError::MissingScope,
        ),
        (
            "rate limited with Retry-After",
            cases.rate_limited,
            CredentialProbeError::rate_limited(Some(cases.expected_retry_after)),
        ),
        (
            "rate limited without Retry-After",
            cases.rate_limited_without_hint,
            CredentialProbeError::rate_limited(None),
        ),
        (
            "unavailable",
            cases.unavailable,
            CredentialProbeError::Unavailable,
        ),
        (
            "invalid data",
            cases.invalid_data,
            CredentialProbeError::InvalidData,
        ),
        (
            "oversized response",
            cases.oversized,
            CredentialProbeError::InvalidData,
        ),
    ];
    for (case, response, expected) in failures {
        check_failure(
            server,
            probe,
            case,
            ANSWERED_CASE_TIMEOUT,
            response,
            expected,
            violations,
        )
        .await;
    }
}

async fn check_failure<Probe: CredentialProbe>(
    server: &ScriptedCredentialProbeHttp,
    probe: &Probe,
    case: &str,
    timeout: Duration,
    response: ScriptedCredentialProbeResponse,
    expected: CredentialProbeError,
    violations: &mut Vec<String>,
) {
    server.push_response(response);
    let (result, traced) = invoke(probe, timeout).await;
    require_egress_span(case, traced, violations);
    match result {
        Some(Err(actual)) if actual == expected => {
            let display = actual.to_string();
            let debug = format!("{actual:?}");
            if display.contains(PRIVATE_PROVIDER_TEXT) || debug.contains(PRIVATE_PROVIDER_TEXT) {
                violations.push(format!("{case} exposed provider response text"));
            }
        }
        Some(Err(actual)) => violations.push(format!(
            "{case} returned failure class {}; expected {}",
            actual.code(),
            expected.code()
        )),
        Some(Ok(_)) => violations.push(format!("{case} response was accepted")),
        None => violations.push(format!("{case} response exceeded the conformance deadline")),
    }
}

/// Runs the probe, built with `timeout`, once and reports whether it opened an `egress.request` span.
async fn invoke(
    probe: &impl CredentialProbe,
    timeout: Duration,
) -> (Option<CredentialProbeResult>, bool) {
    let spans = EgressSpans::default();
    let dispatch = crate::tracing::capture_dispatch(Registry::default().with(spans.clone()));
    let result = tokio::time::timeout(
        timeout + DEADLINE_GRACE,
        probe.probe(b"credential-probe-conformance-secret"),
    )
    .with_subscriber(dispatch)
    .await
    .ok();
    (result, spans.0.load(Ordering::SeqCst) > 0)
}

fn require_egress_span(case: &str, traced: bool, violations: &mut Vec<String>) {
    if !traced {
        violations.push(format!(
            "{case} opened no `{EGRESS_SPAN}` span; send provider calls through baukit_egress::GuardedClient"
        ));
    }
}

/// Counts the `egress.request` spans opened under one probe call.
#[derive(Clone, Default)]
struct EgressSpans(Arc<AtomicUsize>);

impl<S: Subscriber> tracing_subscriber::Layer<S> for EgressSpans {
    fn on_new_span(&self, attributes: &Attributes<'_>, _id: &Id, _context: Context<'_, S>) {
        if attributes.metadata().name() == EGRESS_SPAN {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn fixture_failure(message: &str) -> CredentialProbeConformanceError {
    CredentialProbeConformanceError {
        violations: vec![message.to_owned()],
    }
}

fn finish(violations: Vec<String>) -> Result<(), CredentialProbeConformanceError> {
    if violations.is_empty() {
        Ok(())
    } else {
        Err(CredentialProbeConformanceError { violations })
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderName, HeaderValue};
    use baukit_egress::{AddressPolicy, EgressError, EgressOptions, EgressRequest, GuardedClient};
    use baukit_http::RetryClass;
    use serde_json::Value;
    use url::Url;

    use super::*;
    use baukit_integrations::{CredentialProbeSuccess, ExternalAccountId};

    struct HttpProbe {
        client: GuardedClient,
        endpoint: Url,
        required_scope: Option<&'static str>,
    }

    impl HttpProbe {
        fn new(origin: &str, timeout: Duration, required_scope: Option<&'static str>) -> Self {
            let options = EgressOptions::default()
                .with_policy(AddressPolicy::AllowLoopback)
                .without_circuit_breaker()
                .with_request_timeout(timeout)
                .and_then(|options| {
                    options.with_max_response_bytes(MAX_CREDENTIAL_PROBE_RESPONSE_BYTES)
                })
                .and_then(|options| options.with_max_retry_after(Duration::from_secs(60)))
                .expect("test egress options are valid");
            Self {
                client: GuardedClient::new("credential-probe-test", options)
                    .expect("test client builds"),
                endpoint: Url::parse(&format!("{origin}/credential-check"))
                    .expect("origin is a URL"),
                required_scope,
            }
        }

        async fn execute(&self, credential: &[u8]) -> CredentialProbeResult {
            let credential = HeaderValue::from_bytes(credential)
                .map_err(|_| CredentialProbeError::InvalidData)?;
            let headers =
                HeaderMap::from_iter([(HeaderName::from_static("x-test-credential"), credential)]);
            let response = self
                .client
                .execute(EgressRequest::get(self.endpoint.clone()).with_headers(headers))
                .await
                .map_err(|error| probe_error(&error))?;
            if let Some(scope) = self.required_scope {
                let has_scope = response
                    .headers()
                    .get("x-test-scopes")
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|scopes| {
                        scopes.split(',').map(str::trim).any(|item| item == scope)
                    });
                if !has_scope {
                    return Err(CredentialProbeError::MissingScope);
                }
            }
            let body: Value = serde_json::from_slice(response.body())
                .map_err(|_| CredentialProbeError::InvalidData)?;
            let id = body
                .get("id")
                .and_then(|value| match value {
                    Value::Number(value) => Some(value.to_string()),
                    Value::String(value) => Some(value.clone()),
                    _ => None,
                })
                .ok_or(CredentialProbeError::InvalidData)?;
            let account_id =
                ExternalAccountId::new(id).map_err(|_| CredentialProbeError::InvalidData)?;
            Ok(CredentialProbeSuccess::new(account_id))
        }
    }

    fn probe_error(error: &EgressError) -> CredentialProbeError {
        match error {
            EgressError::Status { status, class, .. } => match (*status, *class) {
                (StatusCode::UNAUTHORIZED, _) => CredentialProbeError::Revoked,
                (StatusCode::FORBIDDEN, _) => CredentialProbeError::MissingScope,
                (StatusCode::TOO_MANY_REQUESTS, RetryClass::RetryAfter(delay)) => {
                    CredentialProbeError::rate_limited(Some(delay))
                }
                (StatusCode::TOO_MANY_REQUESTS, _) => CredentialProbeError::rate_limited(None),
                (status, _) if status.is_server_error() => CredentialProbeError::Unavailable,
                _ => CredentialProbeError::InvalidData,
            },
            EgressError::Timeout => CredentialProbeError::Timeout,
            EgressError::ResponseTooLarge { .. } => CredentialProbeError::InvalidData,
            _ => CredentialProbeError::Unavailable,
        }
    }

    impl CredentialProbe for HttpProbe {
        async fn probe<'a>(&'a self, credential: &'a [u8]) -> CredentialProbeResult {
            self.execute(credential).await
        }
    }

    /// Sends one request with a raw client, which opens no egress span.
    struct RawProbe(String, Duration);

    impl CredentialProbe for RawProbe {
        async fn probe<'a>(&'a self, _credential: &'a [u8]) -> CredentialProbeResult {
            let response = crate::test_http_client()
                .build()
                .map_err(|_| CredentialProbeError::Unavailable)?
                .get(&self.0)
                .timeout(self.1)
                .send()
                .await
                .map_err(|_| CredentialProbeError::Unavailable)?;
            if response.status().is_success() {
                Ok(CredentialProbeSuccess::new(
                    ExternalAccountId::new("account-b")
                        .map_err(|_| CredentialProbeError::InvalidData)?,
                ))
            } else {
                Err(CredentialProbeError::Unavailable)
            }
        }
    }

    #[tokio::test]
    async fn an_adapter_that_bypasses_egress_fails_every_case() {
        let healthy = ScriptedCredentialProbeResponse::ok(br#"{"id":"account-b"}"#);
        let cases = CredentialProbeConformanceCases::new(healthy, "account-b");
        let error = check_credential_probe_conformance(cases, |origin, timeout| {
            RawProbe(origin.to_owned(), timeout)
        })
        .await
        .expect_err("a raw client opens no egress span");
        let untraced = error
            .violations()
            .iter()
            .filter(|violation| violation.contains("opened no `egress.request` span"))
            .count();
        assert_eq!(untraced, 9, "{:?}", error.violations());
    }

    #[tokio::test]
    async fn an_adapter_that_ignores_the_timeout_fails_the_suite() {
        let healthy = ScriptedCredentialProbeResponse::ok(br#"{"id":"account-b"}"#);
        let cases = CredentialProbeConformanceCases::new(healthy, "account-b");
        let error = check_credential_probe_conformance(cases, |origin, _| {
            HttpProbe::new(origin, ANSWERED_CASE_TIMEOUT, None)
        })
        .await
        .expect_err("the adapter waits longer than it was told to");
        assert_eq!(
            error.violations(),
            ["timeout response exceeded the conformance deadline"]
        );
    }

    /// Opens the egress span on a thread without a subscriber before its own request, as a test
    /// that runs in parallel does.
    struct RacedProbe;

    impl CredentialProbe for RacedProbe {
        async fn probe<'a>(&'a self, credential: &'a [u8]) -> CredentialProbeResult {
            const REFUSED_ORIGIN: &str = "http://127.0.0.1:1";
            std::thread::spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime builds")
                    .block_on(
                        HttpProbe::new(REFUSED_ORIGIN, ANSWERED_CASE_TIMEOUT, None)
                            .execute(b"other"),
                    )
            })
            .join()
            .expect("other test ends")
            .expect_err("nothing listens on the refused origin");
            HttpProbe::new(REFUSED_ORIGIN, ANSWERED_CASE_TIMEOUT, None)
                .execute(credential)
                .await
        }
    }

    #[tokio::test]
    async fn a_span_first_opened_by_another_test_is_still_counted() {
        let (_, traced) = invoke(&RacedProbe, ANSWERED_CASE_TIMEOUT).await;
        assert!(traced);
    }

    #[tokio::test]
    async fn header_scoped_adapter_passes_the_shared_suite() {
        let healthy = ScriptedCredentialProbeResponse::ok(br#"{"id":321}"#)
            .with_header("x-test-scopes", "records:read, profile");
        let cases = CredentialProbeConformanceCases::new(healthy, "321")
            .with_missing_scope_response(ScriptedCredentialProbeResponse::ok(br#"{"id":321}"#))
            .with_invalid_data_response(
                ScriptedCredentialProbeResponse::ok(PRIVATE_PROVIDER_TEXT)
                    .with_header("x-test-scopes", "records:read"),
            )
            .with_oversized_response(
                ScriptedCredentialProbeResponse::ok(vec![
                    b'x';
                    MAX_CREDENTIAL_PROBE_RESPONSE_BYTES + 1
                ])
                .with_header("x-test-scopes", "records:read")
                .streamed(),
            );

        check_credential_probe_conformance(cases, |origin, timeout| {
            HttpProbe::new(origin, timeout, Some("records:read"))
        })
        .await
        .expect("header-scoped adapter conforms");
    }

    #[tokio::test]
    async fn status_scoped_adapter_passes_the_shared_suite() {
        let healthy = ScriptedCredentialProbeResponse::ok(br#"{"id":"account-b"}"#);
        let cases = CredentialProbeConformanceCases::new(healthy, "account-b");

        assert_credential_probe_conformance(cases, |origin, timeout| {
            HttpProbe::new(origin, timeout, None)
        })
        .await;
    }

    #[tokio::test]
    async fn fake_http_discards_request_details() {
        let server = ScriptedCredentialProbeHttp::start()
            .await
            .expect("server starts");
        server.push_response(ScriptedCredentialProbeResponse::ok("{}"));
        crate::test_http_client()
            .build()
            .expect("test client builds")
            .get(format!("{}/private-path", server.origin()))
            .header("authorization", "Bearer private-token")
            .send()
            .await
            .expect("request completes");

        assert_eq!(server.calls(), 1);
    }

    #[tokio::test]
    async fn fake_http_can_stream_without_a_content_length() {
        let server = ScriptedCredentialProbeHttp::start()
            .await
            .expect("server starts");
        server.push_response(ScriptedCredentialProbeResponse::ok("streamed").streamed());
        let response = crate::test_http_client()
            .build()
            .expect("test client builds")
            .get(server.origin())
            .send()
            .await
            .expect("request completes");

        assert_eq!(response.content_length(), None);
        assert_eq!(response.text().await.expect("body reads"), "streamed");
    }
}
