use baukit_core::clock::{Clock as _, SystemClock};
use std::{
    any::Any,
    fmt,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::{FromRequestParts, MatchedPath, Request, State},
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
        header::{
            AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_MATCH, LOCATION, RETRY_AFTER,
        },
        request::Parts,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use baukit_resilience::{Deadline, deadline};
use baukit_telemetry::MetricLabel;
use metrics::Gauge;
use opentelemetry::{
    Context, global,
    propagation::{Extractor, Injector},
};
use tokio::time;
use tower_http::{
    catch_panic::CatchPanicLayer,
    cors::{AllowOrigin, CorsLayer},
    limit::RequestBodyLimitLayer,
};
use tracing::Instrument as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use uuid::Uuid;

use crate::{
    ApiError, HttpOptions, IDEMPOTENCY_KEY, ResponseCachePolicy,
    security_headers::{SecurityHeadersLayer, X_BAUKIT_SESSION},
    shedding::ConcurrencyGate,
};

/// The standard request ID header.
pub const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
/// The request header that names the organization a request acts for.
pub const X_ORGANIZATION_ID: HeaderName = HeaderName::from_static("x-organization-id");
/// The response header of a `503` that applies to every route of the service, not only to the one
/// that answered. [`ApiError::service_wide`] sends it.
pub const X_BAUKIT_UNAVAILABLE_SCOPE: HeaderName =
    HeaderName::from_static("x-baukit-unavailable-scope");

const TRACEPARENT: HeaderName = HeaderName::from_static("traceparent");
const TRACESTATE: HeaderName = HeaderName::from_static("tracestate");
const RATE_LIMIT_LIMIT: HeaderName = HeaderName::from_static("ratelimit-limit");
const RATE_LIMIT_REMAINING: HeaderName = HeaderName::from_static("ratelimit-remaining");
const RATE_LIMIT_RESET: HeaderName = HeaderName::from_static("ratelimit-reset");
const PRIVATE_NO_STORE: HeaderValue = HeaderValue::from_static("private, no-store");
const UNMATCHED_ROUTE: &str = "unmatched";

/// Counter metric for completed HTTP requests, labeled `method`, `route`, and `status`.
pub const HTTP_REQUESTS_TOTAL: &str = "http_requests_total";
/// Histogram metric for HTTP request seconds, labeled `method`, `route`, and `status`.
pub const HTTP_REQUEST_DURATION_SECONDS: &str = "http_request_duration_seconds";
/// Gauge metric for HTTP requests holding a concurrency permit, labeled
/// `method` and `route`. Requests still waiting for a permit are not counted.
pub const HTTP_REQUESTS_IN_FLIGHT: &str = "http_requests_in_flight";

/// Required Prometheus buckets for [`HTTP_REQUEST_DURATION_SECONDS`], in seconds.
///
/// This crate records through the metrics facade and deliberately does not own a
/// recorder. The recorder setup (normally `baukit-telemetry`) must pass this
/// slice to `metrics_exporter_prometheus::PrometheusBuilder::set_buckets` or a
/// metric-specific equivalent before installing the recorder.
pub const DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];

tokio::task_local! {
    static CURRENT_REQUEST_ID: RequestId;
}

/// A request identifier accepted from the client or generated as a UUID.
///
/// The defaults stack inserts this value into request extensions, so handlers
/// can use it directly as an Axum extractor.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct RequestId {
    text: String,
    header: HeaderValue,
}

/// Longest client `X-Request-ID` kept as-is, in bytes.
pub const MAX_REQUEST_ID_BYTES: usize = 128;

fn is_safe_request_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_REQUEST_ID_BYTES
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl RequestId {
    fn from_headers(headers: &HeaderMap) -> Self {
        headers
            .get(&X_REQUEST_ID)
            .and_then(|value| {
                let text = value
                    .to_str()
                    .ok()
                    .filter(|text| is_safe_request_id(text))?;
                Some(Self {
                    text: text.to_owned(),
                    header: value.clone(),
                })
            })
            .unwrap_or_else(Self::generate)
    }

    #[expect(
        clippy::expect_used,
        reason = "hyphenated UUID text is ASCII hex digits and hyphens, always a valid header value"
    )]
    fn generate() -> Self {
        let text = Uuid::new_v4().to_string();
        let header = HeaderValue::from_str(&text).expect("UUID text is a valid header value");
        Self { text, header }
    }

    /// Returns the request identifier text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn header_value(&self) -> HeaderValue {
        self.header.clone()
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl<S> FromRequestParts<S> for RequestId
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Self>().cloned().ok_or_else(|| {
            ApiError::internal(std::io::Error::other(
                "RequestId extractor used without baukit_http::layers",
            ))
        })
    }
}

/// Extracts W3C trace context from request headers using the global propagator.
#[must_use]
pub fn extract_trace_context(headers: &HeaderMap) -> Context {
    global::get_text_map_propagator(|propagator| propagator.extract(&HeaderExtractor(headers)))
}

/// Injects `context` into outbound headers using the global W3C propagator.
///
/// Use this for outbound HTTP requests. The response path uses the same helper
/// to expose applicable trace headers to callers.
pub fn inject_trace_context(context: &Context, headers: &mut HeaderMap) {
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(context, &mut HeaderInjector(headers));
    });
}

/// Injects the current tracing span's OpenTelemetry context into outbound headers.
pub fn inject_current_trace_context(headers: &mut HeaderMap) {
    inject_trace_context(&tracing::Span::current().context(), headers);
}

/// Applies the complete Baukit HTTP defaults stack to an Axum router.
///
/// Construct `options` through [`HttpOptions::default`] or
/// [`HttpOptions::from_config`]. Invalid zero-valued public limits are replaced
/// by their sane defaults; validated constructors reject them earlier.
pub fn layers<S>(router: Router<S>, options: HttpOptions) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let options = options.validate().unwrap_or_default();
    let cors = cors_layer(&options);
    let body_size_limit = options.body_size_limit;
    let security_headers = SecurityHeadersLayer::new(options.hsts_max_age);
    let lifecycle = LifecycleState {
        gate: ConcurrencyGate::new(options.concurrency_limit, options.queue_timeout),
        options,
    };

    router
        .layer(RequestBodyLimitLayer::new(body_size_limit))
        .layer(cors)
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(middleware::from_fn_with_state(lifecycle, request_lifecycle))
        .layer(security_headers)
}

fn cors_layer(options: &HttpOptions) -> CorsLayer {
    let allowed_headers = with_additional_headers(
        vec![
            AUTHORIZATION,
            CONTENT_TYPE,
            IF_MATCH,
            IDEMPOTENCY_KEY,
            X_REQUEST_ID,
            X_ORGANIZATION_ID,
            X_BAUKIT_SESSION,
            TRACEPARENT,
            TRACESTATE,
        ],
        &options.additional_allowed_headers,
    );
    let exposed_headers = with_additional_headers(
        vec![
            X_REQUEST_ID,
            TRACEPARENT,
            TRACESTATE,
            RETRY_AFTER,
            X_BAUKIT_UNAVAILABLE_SCOPE,
            RATE_LIMIT_LIMIT,
            RATE_LIMIT_REMAINING,
            RATE_LIMIT_RESET,
            ETAG,
            LOCATION,
        ],
        &options.additional_exposed_headers,
    );
    let mut cors = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(allowed_headers)
        .expose_headers(exposed_headers);
    if !options.allowed_origins.is_empty() {
        cors = cors.allow_origin(AllowOrigin::list(options.allowed_origins.clone()));
    }
    if options.allow_credentials {
        cors = cors.allow_credentials(true);
    }
    cors
}

fn with_additional_headers(
    mut defaults: Vec<HeaderName>,
    additional: &[HeaderName],
) -> Vec<HeaderName> {
    for header in additional {
        if !defaults.contains(header) {
            defaults.push(header.clone());
        }
    }
    defaults
}

fn apply_cache_policy(policy: ResponseCachePolicy, headers: &mut HeaderMap) {
    if policy == ResponseCachePolicy::PrivateNoStore && !headers.contains_key(CACHE_CONTROL) {
        headers.insert(CACHE_CONTROL, PRIVATE_NO_STORE);
    }
}

#[derive(Clone, Debug)]
struct LifecycleState {
    options: HttpOptions,
    gate: ConcurrencyGate,
}

async fn request_lifecycle(
    State(LifecycleState { options, gate }): State<LifecycleState>,
    mut request: Request,
    next: Next,
) -> Response {
    let request_id = RequestId::from_headers(request.headers());
    request.extensions_mut().insert(request_id.clone());
    request
        .extensions_mut()
        .insert(options.json_rejection_codes.clone());
    let scoped_id = request_id.to_string();
    let inner = CURRENT_REQUEST_ID.scope(request_id, lifecycle_inner(options, gate, request, next));
    baukit_telemetry::scope_request_id(scoped_id, inner).await
}

async fn lifecycle_inner(
    options: HttpOptions,
    gate: ConcurrencyGate,
    request: Request,
    next: Next,
) -> Response {
    let request_id = current_request_id();
    let method = bounded_method(request.method());
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or(UNMATCHED_ROUTE, MatchedPath::as_str)
        .to_owned();
    let parent_context = extract_trace_context(request.headers());
    let span_name = format!("{method} {route}");
    let method_label = MetricLabel::fixed(method);
    let span = tracing::info_span!(
        "http.request",
        otel.name = %span_name,
        otel.kind = "server",
        http.request.method = method,
        http.route = %route,
        http.response.status_code = tracing::field::Empty,
        otel.status_code = tracing::field::Empty,
        request_id = %request_id,
    );
    if let Err(error) = span.set_parent(parent_context) {
        tracing::debug!(error = %error, "could not attach inbound trace context");
    }
    let route_label = MetricLabel::bounded(route);

    async move {
        let started = SystemClock.instant();
        let in_flight = metrics::gauge!(
            HTTP_REQUESTS_IN_FLIGHT,
            "method" => method_label.as_label(),
            "route" => route_label.as_label()
        );
        let admitted = with_deadline(
            started,
            options.request_timeout,
            admit_and_run(&gate, in_flight, request, next),
        );

        let mut response = match time::timeout(options.request_timeout, admitted).await {
            Ok(Err(shed)) => shed.into_response(),
            Ok(Ok(mut response)) => {
                if response.extensions_mut().remove::<PanicCaught>().is_some() {
                    tracing::error!("request handler panicked");
                    ApiError::internal_without_cause().into_response()
                } else if response.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::configured_payload_too_large(&options.json_rejection_codes)
                        .into_response()
                } else {
                    response
                }
            }
            Err(_) => {
                tracing::warn!("request timed out");
                ApiError::timeout().into_response()
            }
        };

        let status = response.status();
        record_completion(&method_label, &route_label, status, started.elapsed());

        response
            .headers_mut()
            .insert(X_REQUEST_ID, current_request_id().header_value());
        inject_current_trace_context(response.headers_mut());
        apply_cache_policy(options.response_cache_policy, response.headers_mut());
        response
    }
    .instrument(span)
    .await
}

fn record_completion(
    method: &MetricLabel,
    route: &MetricLabel,
    status: StatusCode,
    elapsed: Duration,
) {
    let status_label = MetricLabel::bounded(status.as_u16().to_string());
    let span = tracing::Span::current();
    span.record("http.response.status_code", status.as_u16());
    if status.is_server_error() {
        span.record("otel.status_code", "ERROR");
    }
    tracing::info!(
        http.request.method = method.as_str(),
        route = route.as_str(),
        status = status.as_u16(),
        duration_seconds = elapsed.as_secs_f64(),
        "request completed"
    );
    metrics::counter!(
        HTTP_REQUESTS_TOTAL,
        "method" => method.as_label(),
        "route" => route.as_label(),
        "status" => status_label.as_label()
    )
    .increment(1);
    metrics::histogram!(
        HTTP_REQUEST_DURATION_SECONDS,
        "method" => method.as_label(),
        "route" => route.as_label(),
        "status" => status_label.as_label()
    )
    .record(elapsed.as_secs_f64());
}

async fn with_deadline<F: Future>(started: Instant, budget: Duration, future: F) -> F::Output {
    match Deadline::after(started, budget) {
        Some(deadline) => deadline::scope(deadline, future).await,
        None => future.await,
    }
}

/// The deadline of the request being served: its start plus
/// [`HttpOptions::request_timeout`], tightened by a [`route_timeout`](crate::route_timeout).
///
/// `None` outside a request handled by [`layers`], and in tasks the handler
/// spawns. Outbound clients cap their timeouts with it; it is never sent to a
/// destination.
#[must_use]
pub fn current_deadline() -> Option<Deadline> {
    deadline::current()
}

async fn admit_and_run(
    gate: &ConcurrencyGate,
    in_flight: Gauge,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let _permit = gate.admit().await?;
    in_flight.increment(1.0);
    let _in_flight = InFlightGuard(in_flight);
    Ok(next.run(request).await)
}

pub(crate) fn current_request_id() -> RequestId {
    CURRENT_REQUEST_ID
        .try_with(Clone::clone)
        .unwrap_or_else(|_| RequestId::generate())
}

fn bounded_method(method: &Method) -> &'static str {
    match *method {
        Method::CONNECT => "CONNECT",
        Method::DELETE => "DELETE",
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        Method::PATCH => "PATCH",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::TRACE => "TRACE",
        _ => "OTHER",
    }
}

#[derive(Clone, Copy, Debug)]
struct PanicCaught;

fn panic_response(_panic: Box<dyn Any + Send + 'static>) -> Response<Body> {
    let mut response = StatusCode::INTERNAL_SERVER_ERROR.into_response();
    response.extensions_mut().insert(PanicCaught);
    response
}

struct InFlightGuard(Gauge);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.decrement(1.0);
    }
}

struct HeaderExtractor<'a>(&'a HeaderMap);

impl Extractor for HeaderExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|value| value.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(HeaderName::as_str).collect()
    }
}

struct HeaderInjector<'a>(&'a mut HeaderMap);

impl Injector for HeaderInjector<'_> {
    fn set(&mut self, key: &str, value: String) {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(key.as_bytes()), value.parse()) {
            self.0.insert(name, value);
        }
    }
}

#[cfg(test)]
mod tests;
