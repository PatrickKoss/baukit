#![cfg(test)]
//! Record a request that calls out and enqueues a job, then replay it without
//! the network and get the same response hash.

use std::{error::Error, sync::Arc};

use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    routing::post,
};
use baukit_config::{Environment, Secret};
use baukit_core::{
    capture::{CAPTURE_HEADER, CapturedClock},
    clock::{Clock, SystemClock, Timestamp},
};
use baukit_egress::{
    AddressPolicy, AllowedEndpoint, EgressOptions, EgressRequest, EgressTransport, GuardedClient,
};
use baukit_http::capture::{CaptureConfig, CaptureLayer};
use baukit_jobs::{JobStore, MemoryJobStore, NewJob};
use baukit_test::replay::{self, ReplaySetup};
use jiff::SignedDuration;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tower::ServiceExt as _;
use url::Url;

const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";
const UPSTREAM: &str = r#"{"rate":"1.25","email":"ops@example.com"}"#;

#[derive(Clone)]
struct AppState {
    client: Arc<GuardedClient>,
    jobs: MemoryJobStore,
    upstream: Url,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

async fn quote(
    State(state): State<AppState>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let response = state
        .client
        .execute(EgressRequest::get(state.upstream.clone()))
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let upstream: Value =
        serde_json::from_slice(response.body()).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let job = NewJob::new("quote.notify", json!({ "email": input["email"] }), 3);
    state
        .jobs
        .enqueue(job)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let quoted_at = (state.clock)();
    let expires_at = (state.clock)() + SignedDuration::from_mins(5);
    Ok(Json(
        json!({ "rate": upstream["rate"], "quoted_at": quoted_at, "expires_at": expires_at }),
    ))
}

fn app(state: AppState) -> Router {
    Router::new()
        .route("/quotes", post(quote))
        .with_state(state)
}

fn client(port: u16, transport: EgressTransport) -> Result<GuardedClient, Box<dyn Error>> {
    let endpoint = AllowedEndpoint::new("127.0.0.1", port, true)?;
    let options = EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint));
    Ok(GuardedClient::new("replay-test", options)?.with_transport(transport))
}

async fn one_shot_upstream() -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("connection");
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).await.expect("request") > 0);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{UPSTREAM}",
            UPSTREAM.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });
    Ok((port, task))
}

fn captured_request() -> Result<Request, Box<dyn Error>> {
    Ok(Request::builder()
        .method("POST")
        .uri("/quotes")
        .header("content-type", "application/json")
        .header("authorization", "Bearer secret-token")
        .header(CAPTURE_HEADER, "1")
        .body(Body::from(r#"{"email":"ada@example.com"}"#))?)
}

#[tokio::test]
async fn a_replayed_request_answers_with_the_recorded_hash() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let config = CaptureConfig {
        capture: true,
        directory: directory.path().to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        redact_fields: vec!["email".to_owned()],
        ..CaptureConfig::default()
    };
    let layer = CaptureLayer::from_config(&config, Environment::Testing)?.ok_or("capture on")?;
    let redactor = layer.redactor().clone();
    let (port, upstream_task) = one_shot_upstream().await?;
    let upstream = Url::parse(&format!("http://127.0.0.1:{port}/rates?pair=EURUSD"))?;
    let live = AppState {
        client: Arc::new(client(port, EgressTransport::Live)?),
        jobs: MemoryJobStore::new(),
        upstream: upstream.clone(),
        clock: Arc::new(|| CapturedClock(SystemClock).now()),
    };
    let response = app(live.clone())
        .layer(layer)
        .oneshot(captured_request()?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    upstream_task.await?;
    assert_eq!(live.jobs.jobs().len(), 1);

    let path = std::fs::read_dir(directory.path())?
        .next()
        .ok_or("one cassette")??
        .path();
    let cassette = replay::load(&path, &redactor)?;
    assert_eq!(cassette.egress().count(), 1);
    assert_eq!(cassette.jobs().count(), 1);

    let replay_jobs = MemoryJobStore::new();
    let outcome = replay::run(&cassette, &redactor, |setup: ReplaySetup| {
        let clock = setup.clock;
        assert!(clock.now() >= cassette.header.recorded_at, "startup reads");
        let state = AppState {
            client: Arc::new(client(port, setup.transport).expect("client")),
            jobs: replay_jobs.clone(),
            upstream,
            clock: Arc::new(move || clock.now()),
        };
        app(state)
    })
    .await?;
    assert!(outcome.matches(), "{outcome:?}");
    assert_eq!(replay_jobs.jobs().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_replay_that_answers_differently_does_not_match() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let config = CaptureConfig {
        capture: true,
        directory: directory.path().to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        ..CaptureConfig::default()
    };
    let layer = CaptureLayer::from_config(&config, Environment::Testing)?.ok_or("capture on")?;
    let redactor = layer.redactor().clone();
    let recorded = Router::new().route("/quotes", post(|| async { "one" }));
    recorded.layer(layer).oneshot(captured_request()?).await?;
    let path = std::fs::read_dir(directory.path())?
        .next()
        .ok_or("one cassette")??
        .path();
    let cassette = replay::load(&path, &redactor)?;
    let outcome = replay::run(&cassette, &redactor, |_| {
        Router::new().route("/quotes", post(|| async { "two" }))
    })
    .await?;
    assert_eq!(outcome.recorded_status, outcome.replayed_status);
    assert!(!outcome.matches());
    Ok(())
}
