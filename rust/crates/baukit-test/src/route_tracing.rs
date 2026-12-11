use std::fmt;

use axum::{
    Router,
    body::Body,
    http::{Method, Request},
};
use baukit_telemetry::testing::TraceCapture;
use serde_json::Value;
use tower::ServiceExt as _;

use crate::{
    route_observability::span_attribute,
    security_probe::{operations, path_parameters},
};

/// The value [`check_routes_traced`] puts into every path parameter.
///
/// It parses as a UUID, so routes with typed id parameters reach their
/// handler, and it names no stored row.
pub const PLACEHOLDER_PATH_VALUE: &str = "00000000-0000-0000-0000-000000000000";

const REQUEST_ID_HEADER: &str = "x-request-id";
const ROUTE_ATTRIBUTE: &str = "http.route";

/// Operations whose request left no `http.request` span with its route.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct RoutesTracedError {
    /// One entry per untraced operation, or one for an unreadable document.
    pub violations: Vec<String>,
}

impl fmt::Display for RoutesTracedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "route tracing failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Checks that every operation in `document` produces an `http.request` span.
///
/// `capture` must be installed on the current thread, with a current-thread
/// Tokio runtime. For each operation the helper fills every path parameter
/// with [`PLACEHOLDER_PATH_VALUE`], sends one bodyless request with a fresh
/// `x-request-id` to `app`, and requires a finished span with that
/// `request_id` whose `http.route` is the operation's path template. Any
/// status counts, so a route that answers 401, 404 or 422 still passes when it
/// traced the request. Returns the labels of the operations it checked.
///
/// # Errors
///
/// Returns one violation per operation without the span, naming the
/// operation, or one when `document` has no paths or no operations.
pub async fn check_routes_traced(
    app: &Router,
    document: &Value,
    capture: &TraceCapture,
) -> Result<Vec<String>, RoutesTracedError> {
    let operations = operations(document).map_err(|error| RoutesTracedError {
        violations: vec![error],
    })?;
    if operations.is_empty() {
        return Err(RoutesTracedError {
            violations: vec!["the OpenAPI document has no operations".to_owned()],
        });
    }
    let mut violations = Vec::new();
    let mut checked = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let label = operation.label();
        let request_id = format!("routes-traced-{index}");
        let uri = placeholder_uri(&operation.path);
        if let Err(error) = send(app, &operation.method, &uri, &request_id).await {
            violations.push(format!("{label}: {error}"));
            continue;
        }
        let traced = capture.finished_spans().iter().any(|span| {
            span_attribute(span, "request_id").as_deref() == Some(request_id.as_str())
                && span_attribute(span, ROUTE_ATTRIBUTE).as_deref() == Some(operation.path.as_str())
        });
        if !traced {
            violations.push(format!(
                "{label}: no `http.request` span with `{ROUTE_ATTRIBUTE}` `{}`",
                operation.path
            ));
        }
        checked.push(label);
    }
    if violations.is_empty() {
        Ok(checked)
    } else {
        Err(RoutesTracedError { violations })
    }
}

/// Panics with every violation [`check_routes_traced`] finds and returns the
/// checked operations otherwise.
pub async fn assert_routes_traced(
    app: &Router,
    document: &Value,
    capture: &TraceCapture,
) -> Vec<String> {
    match check_routes_traced(app, document, capture).await {
        Ok(checked) => checked,
        Err(error) => panic!("{error}"),
    }
}

fn placeholder_uri(path: &str) -> String {
    path_parameters(path)
        .into_iter()
        .fold(path.to_owned(), |uri, name| {
            uri.replace(&format!("{{{name}}}"), PLACEHOLDER_PATH_VALUE)
        })
}

async fn send(app: &Router, method: &str, uri: &str, request_id: &str) -> Result<(), String> {
    let method = Method::from_bytes(method.to_uppercase().as_bytes())
        .map_err(|error| format!("invalid method: {error}"))?;
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(REQUEST_ID_HEADER, request_id)
        .body(Body::empty())
        .map_err(|error| format!("invalid request: {error}"))?;
    app.clone()
        .oneshot(request)
        .await
        .map(drop)
        .map_err(|error| format!("the router failed: {error}"))
}

#[cfg(test)]
mod tests {
    use axum::{
        extract::Path,
        http::StatusCode,
        routing::{get, post},
    };
    use baukit_http::{HttpOptions, layers};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn routes() -> Router {
        Router::new()
            .route("/items", post(|| async { StatusCode::UNAUTHORIZED }))
            .route(
                "/items/{id}",
                get(|Path(id): Path<Uuid>| async move { id.to_string() }),
            )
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

    #[tokio::test(flavor = "current_thread")]
    async fn routes_behind_the_baukit_layers_pass_even_when_they_answer_401() {
        let capture = TraceCapture::install();
        let app = layers(routes(), HttpOptions::default());
        assert_eq!(
            check_routes_traced(&app, &document(), &capture).await,
            Ok(vec!["POST /items".to_owned(), "GET /items/{id}".to_owned()])
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_router_without_the_baukit_layers_names_every_operation() {
        let capture = TraceCapture::install();
        let violations = check_routes_traced(&routes(), &document(), &capture)
            .await
            .err()
            .map(|error| error.violations);
        assert_eq!(
            violations,
            Some(vec![
                "POST /items: no `http.request` span with `http.route` `/items`".to_owned(),
                "GET /items/{id}: no `http.request` span with `http.route` `/items/{id}`"
                    .to_owned(),
            ])
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_documented_route_the_router_does_not_serve_fails() {
        let capture = TraceCapture::install();
        let app = layers(
            Router::new().route("/items", post(|| async { StatusCode::CREATED })),
            HttpOptions::default(),
        );
        let violations = check_routes_traced(&app, &document(), &capture)
            .await
            .err()
            .map(|error| error.violations);
        assert_eq!(
            violations,
            Some(vec![
                "GET /items/{id}: no `http.request` span with `http.route` `/items/{id}`"
                    .to_owned()
            ])
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_document_without_operations_fails() {
        let capture = TraceCapture::install();
        let app = layers(routes(), HttpOptions::default());
        let result = check_routes_traced(&app, &json!({"paths": {}}), &capture).await;
        assert!(result.is_err());
    }

    #[test]
    fn every_path_parameter_gets_the_placeholder() {
        assert_eq!(
            placeholder_uri("/a/{first}/b/{second}"),
            format!("/a/{PLACEHOLDER_PATH_VALUE}/b/{PLACEHOLDER_PATH_VALUE}")
        );
    }
}
