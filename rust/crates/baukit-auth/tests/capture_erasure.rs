#![cfg(test)]
//! A captured request records the authenticated subject, and erasing that
//! subject deletes its cassettes.

use std::future::{Future, ready};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
    middleware,
    routing::get,
};
use baukit_auth::{AuthState, IdentityVerifier, Principal, VerificationError, establish_principal};
use baukit_config::{Environment, Secret};
use baukit_core::capture::CAPTURE_HEADER;
use baukit_http::capture::{CaptureConfig, CaptureLayer};
use tower::ServiceExt as _;

const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";

#[derive(Clone)]
struct TokenIsSubject;

impl IdentityVerifier for TokenIsSubject {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        ready(Ok(Principal::new(token)))
    }
}

fn app(layer: CaptureLayer) -> Router {
    let auth = AuthState::new(TokenIsSubject);
    Router::new()
        .route("/me", get(|| async { "ok" }))
        .layer(middleware::from_fn_with_state(auth, establish_principal))
        .layer(layer)
}

async fn captured_call(app: &Router, subject: &str) {
    let request = Request::builder()
        .uri("/me")
        .header(header::AUTHORIZATION, format!("Bearer {subject}"))
        .header(CAPTURE_HEADER, "1")
        .body(Body::empty())
        .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
}

fn cassette_count(directory: &std::path::Path) -> usize {
    std::fs::read_dir(directory).expect("dir").count()
}

#[tokio::test]
async fn erasing_a_subject_deletes_only_its_cassettes() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = CaptureConfig {
        capture: true,
        directory: directory.path().to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        ..CaptureConfig::default()
    };
    let layer = CaptureLayer::from_config(&config, Environment::Testing)
        .expect("starts")
        .expect("capture is on");
    let app = app(layer.clone());
    captured_call(&app, "user-erased").await;
    captured_call(&app, "user-erased").await;
    captured_call(&app, "user-kept").await;
    assert_eq!(cassette_count(directory.path()), 3);

    assert_eq!(layer.erase_subject("user-erased").expect("erase"), 2);
    assert_eq!(cassette_count(directory.path()), 1);
    assert_eq!(layer.erase_subject("user-erased").expect("erase again"), 0);
    assert_eq!(layer.erase_subject("user-kept").expect("erase other"), 1);
}
