use std::fmt;

use axum::Router;
use baukit_telemetry::testing::TraceCapture;
use opentelemetry_sdk::trace::SpanData;
use serde_json::Value;

use crate::{
    OperationFixtures, RouteExclusion, SecurityTarget,
    security_probe::{Operation, operations, validate_exclusions},
};

const ACCESS_MESSAGE: &str = "request completed";
const REQUEST_ID_HEADER: &str = "x-request-id";
const ROUTE_ATTRIBUTE: &str = "http.route";
const SERVER_ERROR_MIN: u16 = 500;

/// Reads one attribute of an exported span as text.
pub(crate) fn span_attribute(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|attribute| attribute.key.as_str() == key)
        .map(|attribute| attribute.value.as_str().into_owned())
}

/// Two wirings of the same product router: one with working ports and one
/// whose ports fail, so every route can answer 5xx without a test-only route.
pub struct RouteObservabilityCase {
    healthy: Router,
    failing: Router,
    unforced: Vec<RouteExclusion>,
}

impl RouteObservabilityCase {
    /// Probes `healthy` for the span and access line of every route and
    /// `failing` for the error line of a forced 5xx.
    ///
    /// Build `failing` from the same `router` function with port adapters
    /// that return an error from every method.
    #[must_use]
    pub const fn new(healthy: Router, failing: Router) -> Self {
        Self {
            healthy,
            failing,
            unforced: Vec::new(),
        }
    }

    /// Skips the forced 5xx for one route, with the reason printed in every report.
    ///
    /// Use it for routes that never reach a failing port, such as a route
    /// served from configuration.
    #[must_use]
    pub fn without_forced_failure(
        mut self,
        method: &str,
        path: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        self.unforced
            .push(RouteExclusion::new(method, path, reason));
        self
    }
}

/// What [`check_route_observability`] probed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RouteObservabilityReport {
    /// Every route checked for its span and access line.
    pub probed: Vec<String>,
    /// Routes whose forced 5xx produced an error line.
    pub forced_failures: Vec<String>,
    /// Routes left without a forced 5xx, with the reason.
    pub unforced: Vec<RouteExclusion>,
}

impl fmt::Display for RouteObservabilityReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "route observability probed:")?;
        for route in &self.probed {
            writeln!(formatter, "- {route}")?;
        }
        for exclusion in &self.unforced {
            writeln!(
                formatter,
                "- {} has no forced 5xx: {}",
                exclusion.label(),
                exclusion.reason
            )?;
        }
        Ok(())
    }
}

/// Routes whose span, access line or error line broke the contract.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct RouteObservabilityError {
    /// One entry per broken rule.
    pub violations: Vec<String>,
}

impl fmt::Display for RouteObservabilityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "route observability failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Checks the span, access line and 5xx error line of every documented route.
///
/// `capture` must be installed on the current thread, with a current-thread
/// Tokio runtime. For each operation in `document` the helper sends one
/// request to the healthy router with a fresh `x-request-id` and requires:
///
/// - a span named `{METHOD} {template}` whose `http.route` equals the template;
/// - one `request completed` access line with that `request_id`, the
///   template as `route`, and the span's `trace_id`.
///
/// It then sends the same request to the failing router and requires a 5xx
/// status and an `ERROR` line with that `request_id` and the span's
/// `trace_id`, unless the route is listed with
/// [`RouteObservabilityCase::without_forced_failure`].
///
/// # Errors
///
/// Returns every violation, plus one for each exclusion with no reason or no
/// matching route.
pub async fn check_route_observability(
    document: &Value,
    capture: &TraceCapture,
    fixtures: &OperationFixtures,
    case: &RouteObservabilityCase,
) -> Result<RouteObservabilityReport, RouteObservabilityError> {
    let operations = operations(document).map_err(|error| RouteObservabilityError {
        violations: vec![error],
    })?;
    let mut violations = Vec::new();
    validate_exclusions(&case.unforced, &operations, &mut violations);
    let mut report = RouteObservabilityReport {
        unforced: case.unforced.clone(),
        ..RouteObservabilityReport::default()
    };
    let healthy = SecurityTarget::router(case.healthy.clone());
    let failing = SecurityTarget::router(case.failing.clone());
    for (index, operation) in operations.iter().enumerate() {
        let uri = match fixtures.uri(operation) {
            Ok(uri) => uri,
            Err(error) => {
                violations.push(format!("{}: {error}", operation.label()));
                continue;
            }
        };
        let probe = Probe {
            capture,
            fixtures,
            operation,
            uri: &uri,
        };
        let request_id = format!("route-observability-{index}");
        if let Err(error) = probe.healthy(&healthy, &request_id).await {
            violations.push(format!("{}: {error}", operation.label()));
        }
        report.probed.push(operation.label());
        if case
            .unforced
            .iter()
            .any(|unforced| unforced.matches(operation))
        {
            continue;
        }
        let request_id = format!("route-observability-{index}-failing");
        match probe.failing(&failing, &request_id).await {
            Ok(()) => report.forced_failures.push(operation.label()),
            Err(error) => violations.push(format!("{}: {error}", operation.label())),
        }
    }
    if violations.is_empty() {
        Ok(report)
    } else {
        Err(RouteObservabilityError { violations })
    }
}

/// Panics with every violation [`check_route_observability`] finds and
/// returns the report otherwise.
pub async fn assert_route_observability(
    document: &Value,
    capture: &TraceCapture,
    fixtures: &OperationFixtures,
    case: &RouteObservabilityCase,
) -> RouteObservabilityReport {
    match check_route_observability(document, capture, fixtures, case).await {
        Ok(report) => report,
        Err(error) => panic!("{error}"),
    }
}

struct Probe<'a> {
    capture: &'a TraceCapture,
    fixtures: &'a OperationFixtures,
    operation: &'a Operation,
    uri: &'a str,
}

impl Probe<'_> {
    async fn send(&self, target: &SecurityTarget, request_id: &str) -> Result<u16, String> {
        let mut headers = self.fixtures.headers().to_vec();
        headers.push((REQUEST_ID_HEADER.to_owned(), request_id.to_owned()));
        let request = self
            .fixtures
            .request(self.operation, self.uri, &[])
            .with_headers(&headers);
        Ok(target.send(request).await?.status)
    }

    fn server_span(&self, request_id: &str) -> Result<SpanData, String> {
        let name = format!(
            "{} {}",
            self.operation.method.to_uppercase(),
            self.operation.path
        );
        let spans: Vec<SpanData> = self
            .capture
            .finished_spans()
            .into_iter()
            .filter(|span| span_attribute(span, "request_id").as_deref() == Some(request_id))
            .collect();
        let Some(span) = spans.iter().find(|span| span.name == name) else {
            let names: Vec<_> = spans.iter().map(|span| span.name.to_string()).collect();
            return Err(format!("no `{name}` span, request spans were {names:?}"));
        };
        if span_attribute(span, ROUTE_ATTRIBUTE).as_deref() != Some(self.operation.path.as_str()) {
            return Err(format!(
                "`{ROUTE_ATTRIBUTE}` is not the template `{}`",
                self.operation.path
            ));
        }
        Ok(span.clone())
    }

    fn lines_for(&self, request_id: &str) -> Vec<Value> {
        self.capture
            .log_lines()
            .into_iter()
            .filter(|line| line.get("request_id").and_then(Value::as_str) == Some(request_id))
            .collect()
    }

    async fn healthy(&self, target: &SecurityTarget, request_id: &str) -> Result<(), String> {
        self.send(target, request_id).await?;
        let span = self.server_span(request_id)?;
        let trace_id = span.span_context.trace_id().to_string();
        let access: Vec<Value> = self
            .lines_for(request_id)
            .into_iter()
            .filter(|line| line.get("message").and_then(Value::as_str) == Some(ACCESS_MESSAGE))
            .collect();
        let [line] = access.as_slice() else {
            return Err(format!(
                "expected one `{ACCESS_MESSAGE}` line with the request id, found {}",
                access.len()
            ));
        };
        if line.get("route").and_then(Value::as_str) != Some(self.operation.path.as_str()) {
            return Err("the access line `route` is not the template".to_owned());
        }
        if line.get("trace_id").and_then(Value::as_str) != Some(trace_id.as_str()) {
            return Err("the access line `trace_id` is not the span's".to_owned());
        }
        Ok(())
    }

    async fn failing(&self, target: &SecurityTarget, request_id: &str) -> Result<(), String> {
        let status = self.send(target, request_id).await?;
        if status < SERVER_ERROR_MIN {
            return Err(format!(
                "the failing wiring answered {status}; a failing port must produce a 5xx"
            ));
        }
        let span = self.server_span(request_id)?;
        let trace_id = span.span_context.trace_id().to_string();
        let has_error_line = self.lines_for(request_id).iter().any(|line| {
            line.get("level").and_then(Value::as_str) == Some("ERROR")
                && line.get("trace_id").and_then(Value::as_str) == Some(trace_id.as_str())
        });
        if has_error_line {
            Ok(())
        } else {
            Err(format!(
                "the forced {status} wrote no ERROR line with the request id and trace id"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        extract::Path,
        http::StatusCode,
        routing::{get, post},
    };
    use baukit_http::{ApiError, HttpOptions, layers};
    use serde_json::json;

    use super::*;

    #[derive(Clone, Copy)]
    enum Wiring {
        Healthy,
        Failing,
        FailingWithoutCause,
        FailingAsClientError,
    }

    fn outcome(wiring: Wiring) -> Result<StatusCode, ApiError> {
        match wiring {
            Wiring::Healthy => Ok(StatusCode::OK),
            Wiring::Failing => Err(ApiError::internal(std::io::Error::other(
                "repository unavailable",
            ))),
            Wiring::FailingWithoutCause => Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "An internal error occurred",
            )),
            Wiring::FailingAsClientError => Err(ApiError::not_found("gone")),
        }
    }

    fn app(wiring: Wiring) -> Router {
        let routes = Router::new()
            .route("/items", post(move || async move { outcome(wiring) }))
            .route(
                "/items/{id}",
                get(move |Path(_id): Path<String>| async move { outcome(wiring) }),
            );
        layers(routes, HttpOptions::default())
    }

    fn document() -> Value {
        json!({
            "openapi": "3.1.0",
            "paths": {
                "/items": {"post": {}},
                "/items/{id}": {"get": {}},
            }
        })
    }

    fn fixtures() -> OperationFixtures {
        OperationFixtures::new().path_value("id", "item-1").body(
            "post",
            "/items",
            json!({"name": "x"}),
        )
    }

    async fn run(case: &RouteObservabilityCase) -> Result<RouteObservabilityReport, Vec<String>> {
        let capture = TraceCapture::install();
        check_route_observability(&document(), &capture, &fixtures(), case)
            .await
            .map_err(|error| error.violations)
    }

    #[test]
    fn a_query_goes_only_to_its_operation() {
        let fixtures = fixtures().query("GET", "/items/{id}", "from=2026-01-01T00:00:00Z");
        let uris = operations(&document()).map(|all| {
            all.iter()
                .map(|operation| fixtures.uri(operation))
                .collect::<Vec<_>>()
        });
        let expected = ["/items", "/items/item-1?from=2026-01-01T00:00:00Z"];
        assert_eq!(uris, Ok(expected.map(|uri| Ok(uri.to_owned())).to_vec()));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn baukit_http_routes_with_a_failing_port_pass() {
        let case = RouteObservabilityCase::new(app(Wiring::Healthy), app(Wiring::Failing));
        let report = run(&case).await;
        let Ok(report) = report else {
            panic!("{report:?}");
        };
        assert_eq!(report.probed, ["POST /items", "GET /items/{id}"]);
        assert_eq!(report.forced_failures, report.probed);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_route_without_the_baukit_span_fails() {
        let bare = Router::new()
            .route("/items", post(|| async { outcome(Wiring::Healthy) }))
            .route("/items/{id}", get(|| async { outcome(Wiring::Healthy) }));
        let case = RouteObservabilityCase::new(bare, app(Wiring::Failing));
        let violations = run(&case).await.err().unwrap_or_default();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(
            violations[0].starts_with("POST /items: no `POST /items` span"),
            "{violations:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_5xx_without_an_error_line_fails() {
        let case =
            RouteObservabilityCase::new(app(Wiring::Healthy), app(Wiring::FailingWithoutCause));
        let violations = run(&case).await.err().unwrap_or_default();
        assert_eq!(
            violations,
            [
                "POST /items: the forced 500 wrote no ERROR line with the request id and trace id",
                "GET /items/{id}: the forced 500 wrote no ERROR line with the request id and trace id",
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failing_wiring_that_answers_4xx_fails() {
        let case =
            RouteObservabilityCase::new(app(Wiring::Healthy), app(Wiring::FailingAsClientError));
        let violations = run(&case).await.err().unwrap_or_default();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations[0].contains("answered 404"), "{violations:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unforced_route_is_reported_and_needs_a_reason() {
        let case = RouteObservabilityCase::new(app(Wiring::Healthy), app(Wiring::Healthy))
            .without_forced_failure("get", "/items/{id}", "served from memory")
            .without_forced_failure("post", "/items", "");
        let violations = run(&case).await.err().unwrap_or_default();
        assert_eq!(violations, ["exclusion POST /items has no reason"]);

        let case = RouteObservabilityCase::new(app(Wiring::Healthy), app(Wiring::Failing))
            .without_forced_failure("get", "/items/{id}", "served from memory");
        let report = run(&case).await;
        let Ok(report) = report else {
            panic!("{report:?}");
        };
        assert_eq!(report.forced_failures, ["POST /items"]);
        assert!(report.to_string().contains("served from memory"));
    }
}
