//! A server error marks the request span as failed, so tail sampling keeps its trace.

use axum::{Router, body::Body, http::Request, http::StatusCode, routing::get};
use baukit_http::{HttpOptions, finalize};
use baukit_telemetry::testing::TraceCapture;
use opentelemetry::trace::Status;
use tower::ServiceExt as _;

async fn request_status(path: &str) -> Result<Status, Box<dyn std::error::Error>> {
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
    Ok(span.status)
}

#[tokio::test]
async fn a_server_error_marks_the_span_as_an_error() -> Result<(), Box<dyn std::error::Error>> {
    assert!(matches!(
        request_status("/fails").await?,
        Status::Error { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn a_client_error_leaves_the_span_status_unset() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(request_status("/missing").await?, Status::Unset);
    Ok(())
}
