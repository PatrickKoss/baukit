//! The request span has kind `server`, and a server error marks it as failed, so tail sampling keeps
//! its trace.

use axum::{Router, body::Body, http::Request, http::StatusCode, routing::get};
use baukit_http::{HttpOptions, finalize};
use baukit_telemetry::testing::TraceCapture;
use opentelemetry::trace::{SpanKind, Status};
use opentelemetry_sdk::trace::SpanData;
use tower::ServiceExt as _;

async fn request_span(path: &str) -> Result<SpanData, Box<dyn std::error::Error>> {
    let capture = TraceCapture::install();
    let app = finalize(
        Router::new()
            .route("/fails", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route("/missing", get(|| async { StatusCode::NOT_FOUND })),
        HttpOptions::default(),
    );
    let request = Request::builder().uri(path).body(Body::empty())?;
    app.oneshot(request).await?;
    let span = capture
        .span(&format!("GET {path}"))
        .ok_or("the request span was not exported")?;
    Ok(span)
}

#[tokio::test]
async fn the_request_span_has_the_kind_server() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(request_span("/missing").await?.span_kind, SpanKind::Server);
    Ok(())
}

#[tokio::test]
async fn a_server_error_marks_the_span_as_an_error() -> Result<(), Box<dyn std::error::Error>> {
    assert!(matches!(
        request_span("/fails").await?.status,
        Status::Error { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn a_client_error_leaves_the_span_status_unset() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(request_span("/missing").await?.status, Status::Unset);
    Ok(())
}
