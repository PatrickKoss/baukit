use std::{
    borrow::Cow,
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, ready},
    time::Duration,
};

use axum::{
    body::Bytes,
    http::{HeaderMap, Method, Request, Response, StatusCode},
};
use baukit_http::RetryClass;
use baukit_resilience::Outcome;
use baukit_telemetry::MetricLabel;
use http_body::{Body as HttpBody, Frame};
use tokio::{
    sync::OwnedSemaphorePermit,
    time::{Instant, Sleep},
};
use tonic::{Code, Status, body::Body};
use tower::Service;
use tracing::{Instrument, Span};
use url::Url;

use crate::{
    EgressClientError, EgressError, EgressOptions, EgressTransport, HostAllowlist, Resolver,
    SystemResolver, UnrecordedReason,
    breaker::{Admitted, Guard, error_outcome, judges_destination, status_outcome},
    client::{
        HTTP_SCHEME, Transport, allowlisted_headers, check_destination, classify_status,
        client_builder, deployment_hosts, record_error, request_span, request_timeout, send_error,
        with_trace_headers,
    },
    metrics::{
        SUCCESS, class_label, outcome_label, record_duration, record_outcome, record_request,
    },
    named_hosts::{NamedHosts, USER_CHOSEN, withhold_host},
};

/// gRPC servers by default close a connection that is pinged more often than this:
/// <https://github.com/grpc/grpc/blob/master/doc/keepalive.md>.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(300);
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(20);
/// Shorter than [`KEEP_ALIVE_INTERVAL`], so only connections with an open call are pinged.
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const GRPC_TIMEOUT: &str = "grpc-timeout";
const CANCELED: &str = "canceled";

/// A gRPC channel over TCP that reaches only the destination the address policy allows.
///
/// Give it to a generated `tonic` client or to `tonic::client::Grpc`. It connects
/// on the first call, so a process starts while the server is down. Each new
/// connection resolves the host, checks every answer and dials only checked
/// addresses, as in [`GuardedClient`](crate::GuardedClient), with the same TLS
/// roots and no proxy. Calls share one HTTP/2 connection. After 90 seconds without
/// a new call the channel stops using it, and the next call connects and checks
/// again. Cloning shares the connection, the breaker and the in-flight counts.
///
/// [`EgressOptions::request_timeout`] covers a whole call, up to the status the
/// server sends last. Use [`Self::streaming`] for calls that stay open longer.
/// The caller's request deadline and the `grpc-timeout` of the request shorten it.
///
/// Every call ends with a [`tonic::Status`] error when the guard or the network
/// fails it. The [`EgressError`] is the status's source.
///
/// [`EgressOptions::max_response_bytes`] limits all messages of one call together.
/// Streaming calls have no total limit; `tonic` limits each message to the
/// client's `max_decoding_message_size`. The options about redirects and error bodies
/// have no effect, and the options about retry headers apply only to answers with an
/// HTTP status other than `200`, which a proxy sends.
pub struct GuardedGrpcChannel<R: Resolver = SystemResolver> {
    shared: Arc<Shared>,
    resolver: Arc<R>,
    calls: Calls,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Calls {
    Bounded,
    Streaming,
}

#[derive(Clone)]
struct Shared {
    client: reqwest::Client,
    origin: Url,
    options: EgressOptions,
    deployment_hosts: Option<HostAllowlist>,
    guard: Guard,
    stream_guard: Guard,
    hosts: NamedHosts,
    transport: EgressTransport,
}

impl<R: Resolver> Clone for GuardedGrpcChannel<R> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            resolver: Arc::clone(&self.resolver),
            calls: self.calls,
        }
    }
}

impl<R: Resolver> fmt::Debug for GuardedGrpcChannel<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GuardedGrpcChannel")
            .field("destination", &self.shared.guard.destination().as_str())
            .field(
                "host",
                &self
                    .shared
                    .hosts
                    .name(&self.shared.origin)
                    .as_deref()
                    .unwrap_or(USER_CHOSEN),
            )
            .field("calls", &self.calls)
            .finish_non_exhaustive()
    }
}

impl GuardedGrpcChannel {
    /// Builds a channel to `url` that resolves through the operating system.
    ///
    /// `destination` is the `destination` metric label, so it must be a fixed
    /// name, never a host or URL. Only the scheme, host and port of `url` are used.
    /// `http` needs a policy that allows plain HTTP, such as
    /// [`AddressPolicy::OnlyEndpoint`](crate::AddressPolicy::OnlyEndpoint).
    ///
    /// # Errors
    ///
    /// Fails like [`Self::with_resolver`].
    pub fn new(
        destination: impl Into<Cow<'static, str>>,
        url: Url,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        Self::with_resolver(destination, url, SystemResolver, options)
    }
}

impl<R: Resolver> GuardedGrpcChannel<R> {
    /// Builds a channel to `url` that resolves through `resolver`.
    ///
    /// A URL the policy or an allowlist refuses fails each call, not this constructor.
    ///
    /// # Errors
    ///
    /// Returns [`EgressClientError`] when the TLS backend fails to initialize or
    /// [`ALLOWED_HOSTS_ENV`](crate::ALLOWED_HOSTS_ENV) is set to an invalid
    /// [`HostAllowlist`].
    pub fn with_resolver(
        destination: impl Into<Cow<'static, str>>,
        url: Url,
        resolver: R,
        options: EgressOptions,
    ) -> Result<Self, EgressClientError> {
        let resolver = Arc::new(resolver);
        let guard = Guard::new(
            MetricLabel::bounded(destination),
            options.circuit_breaker().copied(),
            options.max_in_flight(),
        );
        Ok(Self {
            shared: Arc::new(Shared {
                client: build_client(&resolver, &url, &options, None)?,
                origin: url,
                deployment_hosts: deployment_hosts()?,
                hosts: NamedHosts::register(guard.destination(), &options),
                options,
                stream_guard: guard.with_own_bulkheads(),
                guard,
                transport: EgressTransport::Live,
            }),
            resolver,
            calls: Calls::Bounded,
        })
    }

    /// Presents a client certificate to a server that asks for one.
    ///
    /// `certificate_pem` holds the certificate and its chain, `key_pem` the
    /// private key. Neither appears in `Debug` output or in errors.
    ///
    /// # Errors
    ///
    /// Returns [`EgressClientError`] when a PEM is malformed or empty, or when the
    /// key does not belong to the certificate.
    pub fn with_client_identity_pem(
        mut self,
        certificate_pem: &[u8],
        key_pem: &[u8],
    ) -> Result<Self, EgressClientError> {
        let pem = [certificate_pem, b"\n", key_pem].concat();
        let identity =
            reqwest::Identity::from_pem(&pem).map_err(|_| EgressClientError::identity())?;
        let shared = Arc::make_mut(&mut self.shared);
        shared.client = build_client(
            &self.resolver,
            &shared.origin,
            &shared.options,
            Some(identity),
        )?;
        Ok(self)
    }

    /// Sends calls through `transport`. With [`EgressTransport::Cassette`],
    /// every call fails with [`EgressError::Unrecorded`].
    #[must_use]
    pub fn with_transport(mut self, transport: EgressTransport) -> Self {
        Arc::make_mut(&mut self.shared).transport = transport;
        self
    }

    /// Returns a channel for calls that stay open, with the same connection and breaker.
    ///
    /// [`EgressOptions::request_timeout`] and the caller's request deadline then
    /// cover only the wait for the response headers. Some servers send those with
    /// their first message. After the headers a call lasts until the server ends
    /// it, the caller drops it, its `grpc-timeout` passes or the connection dies.
    /// An HTTP/2 ping every five minutes finds a dead connection that TCP does not.
    ///
    /// Open streams have an in-flight cap of their own, also
    /// [`EgressOptions::max_in_flight`], so they never take the slots of other calls.
    #[must_use]
    pub fn streaming(&self) -> Self {
        Self {
            calls: Calls::Streaming,
            ..self.clone()
        }
    }
}

fn build_client<R: Resolver>(
    resolver: &Arc<R>,
    url: &Url,
    options: &EgressOptions,
    identity: Option<reqwest::Identity>,
) -> Result<reqwest::Client, EgressClientError> {
    let transport = if url.scheme() == HTTP_SCHEME {
        Transport::PlainHttp
    } else {
        Transport::Https
    };
    let builder = client_builder(Arc::clone(resolver), options, transport)
        .http2_prior_knowledge()
        .http2_keep_alive_interval(KEEP_ALIVE_INTERVAL)
        .http2_keep_alive_timeout(KEEP_ALIVE_TIMEOUT)
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT);
    match identity {
        Some(identity) => builder.identity(identity),
        None => builder,
    }
    .build()
    .map_err(EgressClientError::http)
}

impl<R: Resolver> Service<Request<Body>> for GuardedGrpcChannel<R> {
    type Response = Response<Body>;
    type Error = Status;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Status>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Status>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let shared = Arc::clone(&self.shared);
        let calls = self.calls;
        Box::pin(async move { shared.send(request, calls).await.map_err(to_status) })
    }
}

/// How long one call may take.
struct Budget {
    headers: Duration,
    total: Option<Duration>,
    judged: bool,
}

impl Shared {
    async fn send(
        &self,
        request: Request<Body>,
        calls: Calls,
    ) -> Result<Response<Body>, EgressError> {
        let span = request_span(&Method::POST, &self.origin, &self.hosts);
        let guard = match calls {
            Calls::Bounded => &self.guard,
            Calls::Streaming => &self.stream_guard,
        };
        let (budget, admitted) =
            self.admit(guard, request.headers(), calls)
                .inspect_err(|error| {
                    record_error(&span, error);
                    record_request(guard.destination(), Err(error));
                })?;
        let mut call = Call {
            guard: guard.clone(),
            admitted: Some(admitted),
            slot: None,
            status: None,
            judged: budget.judged,
            finished: false,
            span: span.clone(),
        };
        let outbound = span.in_scope(|| self.outbound(request));
        let started = Instant::now();
        let sent = tokio::time::timeout(budget.headers, self.client.execute(outbound))
            .instrument(span)
            .await
            .map_or(Err(EgressError::Timeout), |sent| {
                sent.map_err(|error| {
                    let hidden_host = self.hosts.hidden_host(&self.origin);
                    withhold_host(send_error(error), hidden_host.as_deref())
                })
            });
        record_duration(guard.destination(), started.elapsed());
        let response = match sent.and_then(|response| self.check_http_status(response)) {
            Ok(response) => response,
            Err(error) => return Err(call.fail(error)),
        };
        call.answered(response.status());
        if calls == Calls::Streaming {
            call.judged = false;
        }
        if let Some(status) = Status::from_header_map(response.headers()) {
            call.finish(status.code());
        }
        let (parts, body) = Response::<reqwest::Body>::from(response).into_parts();
        let limit = (calls == Calls::Bounded).then(|| self.options.max_response_bytes());
        let body = CallBody {
            inner: Some(body),
            call,
            timer: budget
                .total
                .and_then(|total| started.checked_add(total))
                .map(|end| Box::pin(tokio::time::sleep_until(end))),
            received: 0,
            limit,
        };
        Ok(Response::from_parts(parts, Body::new(body)))
    }

    fn admit(
        &self,
        guard: &Guard,
        headers: &HeaderMap,
        calls: Calls,
    ) -> Result<(Budget, Admitted), EgressError> {
        if let EgressTransport::Cassette(_) = &self.transport {
            return Err(EgressError::Unrecorded {
                method: Method::POST,
                reason: UnrecordedReason::Grpc,
            });
        }
        check_destination(&self.origin, &self.options, self.deployment_hosts.as_ref())?;
        let budget = self.budget(headers, calls)?;
        Ok((budget, guard.admit(&self.origin)?))
    }

    fn budget(&self, headers: &HeaderMap, calls: Calls) -> Result<Budget, EgressError> {
        let (allowed, judged) = request_timeout(&self.options)?;
        let requested = grpc_timeout(headers);
        let wait = requested.map_or(allowed, |requested| requested.min(allowed));
        Ok(Budget {
            headers: wait,
            total: match calls {
                Calls::Bounded => Some(wait),
                Calls::Streaming => requested,
            },
            judged: judged && judges_destination(wait, self.options.request_timeout()),
        })
    }

    fn outbound(&self, request: Request<Body>) -> reqwest::Request {
        let (parts, body) = request.into_parts();
        let mut url = self.origin.clone();
        url.set_path(parts.uri.path());
        url.set_query(None);
        let mut outbound = reqwest::Request::new(parts.method, url);
        *outbound.headers_mut() = with_trace_headers(parts.headers);
        *outbound.body_mut() = Some(reqwest::Body::wrap(SyncBody(Mutex::new(body))));
        outbound
    }

    fn check_http_status(
        &self,
        response: reqwest::Response,
    ) -> Result<reqwest::Response, EgressError> {
        let status = response.status();
        if status == StatusCode::OK {
            return Ok(response);
        }
        Err(EgressError::Status {
            status,
            class: classify_status(status, response.headers(), &self.options),
            body: None,
            headers: Box::new(allowlisted_headers(
                response.headers(),
                self.options.error_headers(),
            )),
        })
    }
}

/// Reads the timeout the caller set with `tonic::Request::set_timeout`.
fn grpc_timeout(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(GRPC_TIMEOUT)?.to_str().ok()?;
    let (digits, unit) = value.split_at_checked(value.len().checked_sub(1)?)?;
    let amount = digits.parse::<u32>().ok()?;
    let unit = match unit {
        "H" => Duration::from_secs(60 * 60),
        "M" => Duration::from_secs(60),
        "S" => Duration::from_secs(1),
        "m" => Duration::from_millis(1),
        "u" => Duration::from_micros(1),
        "n" => Duration::from_nanos(1),
        _ => return None,
    };
    unit.checked_mul(amount)
}

/// One admitted call. It records its outcome, its sample and its slot once,
/// also when the caller drops it.
struct Call {
    guard: Guard,
    admitted: Option<Admitted>,
    slot: Option<OwnedSemaphorePermit>,
    status: Option<StatusCode>,
    judged: bool,
    finished: bool,
    span: Span,
}

impl Call {
    fn answered(&mut self, status: StatusCode) {
        self.status = Some(status);
        self.span
            .record("http.response.status_code", status.as_u16());
    }

    /// Reports the first judgement of the destination to the breaker.
    fn settle(&mut self, outcome: Outcome) {
        if let Some(admitted) = self.admitted.take() {
            self.slot = Some(self.guard.finish(admitted, outcome));
        }
    }

    fn finish(&mut self, code: Code) {
        self.span.record("rpc.grpc.status_code", i32::from(code));
        let Some(class) = code_class(code) else {
            self.close(Outcome::Success, SUCCESS);
            return;
        };
        self.span.record("error.type", "upstream_status");
        let outcome = match status_outcome(class) {
            Outcome::Timeout if !self.judged => Outcome::Ignored,
            outcome => outcome,
        };
        self.close(outcome, class_label(class));
    }

    fn fail(&mut self, error: EgressError) -> EgressError {
        if let EgressError::Status { status, .. } = &error {
            self.status = Some(*status);
        }
        record_error(&self.span, &error);
        let outcome = match &error {
            EgressError::Status { class, .. } => status_outcome(*class),
            error => error_outcome(error, self.judged),
        };
        self.close(outcome, outcome_label(&error));
        error
    }

    fn close(&mut self, outcome: Outcome, label: &'static str) {
        self.settle(outcome);
        self.slot = None;
        if !self.finished {
            self.finished = true;
            record_outcome(self.guard.destination(), self.status, label);
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let answered = self.admitted.is_none();
        self.close(Outcome::Ignored, if answered { SUCCESS } else { CANCELED });
    }
}

/// How a gRPC status counts, `None` for `OK`.
const fn code_class(code: Code) -> Option<RetryClass> {
    Some(match code {
        Code::Ok => return None,
        Code::Unavailable | Code::Internal | Code::Unknown | Code::DataLoss => {
            RetryClass::Unavailable
        }
        Code::DeadlineExceeded => RetryClass::Timeout,
        Code::ResourceExhausted => RetryClass::RateLimited,
        Code::Unauthenticated | Code::PermissionDenied => RetryClass::Revoked,
        _ => RetryClass::Permanent,
    })
}

fn to_status(error: EgressError) -> Status {
    let code = match &error {
        EgressError::Destination(_)
        | EgressError::BlockedAddress
        | EgressError::Unrecorded { .. } => Code::FailedPrecondition,
        EgressError::Resolve | EgressError::Transport(_) | EgressError::CircuitOpen { .. } => {
            Code::Unavailable
        }
        EgressError::Timeout => Code::DeadlineExceeded,
        EgressError::Saturated | EgressError::ResponseTooLarge { .. } => Code::ResourceExhausted,
        EgressError::Status { status, .. } => http_status_code(*status),
    };
    let mut status = Status::new(code, error.to_string());
    status.set_source(Arc::new(error));
    status
}

/// The code for an answer that is not gRPC, as a proxy in between sends it.
///
/// Follows <https://github.com/grpc/grpc/blob/master/doc/http-grpc-status-mapping.md>.
const fn http_status_code(status: StatusCode) -> Code {
    match status {
        StatusCode::BAD_REQUEST => Code::Internal,
        StatusCode::UNAUTHORIZED => Code::Unauthenticated,
        StatusCode::FORBIDDEN => Code::PermissionDenied,
        StatusCode::NOT_FOUND => Code::Unimplemented,
        StatusCode::TOO_MANY_REQUESTS
        | StatusCode::BAD_GATEWAY
        | StatusCode::SERVICE_UNAVAILABLE
        | StatusCode::GATEWAY_TIMEOUT => Code::Unavailable,
        _ => Code::Unknown,
    }
}

/// Makes a request body `Sync`, which `reqwest` requires and `tonic` does not offer.
struct SyncBody(Mutex<Body>);

impl HttpBody for SyncBody {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        let body = self.0.get_mut().unwrap_or_else(PoisonError::into_inner);
        Pin::new(body).poll_frame(context)
    }
}

/// A response body that ends its [`Call`] with the status in the trailers.
struct CallBody {
    inner: Option<reqwest::Body>,
    call: Call,
    timer: Option<Pin<Box<Sleep>>>,
    received: usize,
    limit: Option<usize>,
}

impl CallBody {
    fn poll_guarded(
        &mut self,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, EgressError>>> {
        let Some(inner) = &mut self.inner else {
            return Poll::Ready(None);
        };
        if let Some(timer) = &mut self.timer
            && timer.as_mut().poll(context).is_ready()
        {
            return Poll::Ready(Some(Err(EgressError::Timeout)));
        }
        let Some(frame) = ready!(Pin::new(inner).poll_frame(context)) else {
            return Poll::Ready(None);
        };
        Poll::Ready(Some(
            frame
                .map_err(send_error)
                .and_then(|frame| self.accept(frame)),
        ))
    }

    fn accept(&mut self, frame: Frame<Bytes>) -> Result<Frame<Bytes>, EgressError> {
        if let Some(data) = frame.data_ref()
            && !data.is_empty()
        {
            self.received = self.received.saturating_add(data.len());
            if let Some(limit) = self.limit.filter(|limit| self.received > *limit) {
                return Err(EgressError::ResponseTooLarge { limit });
            }
            self.call.settle(Outcome::Success);
        }
        if let Some(trailers) = frame.trailers_ref() {
            let status = Status::from_header_map(trailers);
            self.call
                .finish(status.map_or(Code::Unknown, |status| status.code()));
            self.inner = None;
        }
        Ok(frame)
    }
}

impl HttpBody for CallBody {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Status>>> {
        let polled = match ready!(self.poll_guarded(context)) {
            Some(Ok(frame)) => return Poll::Ready(Some(Ok(frame))),
            Some(Err(error)) => Some(Err(to_status(self.call.fail(error)))),
            None => {
                if !self.call.finished {
                    self.call.finish(Code::Unknown);
                }
                None
            }
        };
        self.inner = None;
        Poll::Ready(polled)
    }
}
