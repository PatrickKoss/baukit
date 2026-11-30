//! The request id reaches code that only depends on `baukit-telemetry`, such as a job enqueue.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
    routing::get,
};
use baukit_http::{HttpOptions, X_REQUEST_ID, finalize};
use tower::ServiceExt as _;

async fn scoped_request_id() -> String {
    baukit_telemetry::current_request_id().unwrap_or_default()
}

#[tokio::test]
async fn handlers_see_the_request_id_through_baukit_telemetry()
-> Result<(), Box<dyn std::error::Error>> {
    let app = finalize(
        Router::new().route("/scoped", get(scoped_request_id)),
        HttpOptions::default(),
    );
    let request = Request::builder()
        .uri("/scoped")
        .header(X_REQUEST_ID, "caller-id-456")
        .body(Body::empty())?;
    let response = app.oneshot(request).await?;
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    assert_eq!(&body[..], b"caller-id-456");
    Ok(())
}

#[test]
fn no_request_id_outside_a_request() {
    assert_eq!(baukit_telemetry::current_request_id(), None);
}
