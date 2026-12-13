//! Records a request that calls out and creates an item, whose job goes to `job_outbox`, then
//! replays the cassette with the upstream gone and expects the same response hash.

use std::{error::Error, path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    routing::{get, post},
};
use baukit_config::{Environment, Secret};
use baukit_core::{
    capture::{CAPTURE_HEADER, CapturedClock},
    clock::{Clock, SystemClock},
    rng::OsSecretRng,
};
use baukit_egress::{AddressPolicy, EgressOptions, EgressRequest, EgressTransport, GuardedClient};
use baukit_http::capture::{CaptureConfig, CaptureLayer};
use baukit_test::replay;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use url::Url;

use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_services::ItemService;

const KEY: &str = "replay-fixture-key-of-at-least-32-bytes";

struct AppState<C> {
    client: GuardedClient,
    upstream: Url,
    clock: C,
    items: ItemService<PostgresItemRepository, C, OsSecretRng>,
}

async fn create_quoted_item<C: Clock>(
    State(state): State<Arc<AppState<C>>>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let answer = state
        .client
        .execute(EgressRequest::get(state.upstream.clone()))
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let quote: Value =
        serde_json::from_slice(answer.body()).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let item = state
        .items
        .create("replay-owner", name.to_owned())
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({
        "name": item.name,
        "rate": quote.get("rate"),
        "quoted_at_us": state.clock.now().as_microsecond(),
    })))
}

fn app<C: Clock + Clone + 'static>(
    pool: &PgPool,
    upstream: &Url,
    transport: EgressTransport,
    clock: C,
) -> Result<Router, Box<dyn Error>> {
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    let state = AppState {
        client: GuardedClient::new("replay-upstream", options)?.with_transport(transport),
        upstream: upstream.clone(),
        clock: clock.clone(),
        items: ItemService::new(
            Arc::new(PostgresItemRepository::new(pool.clone())),
            clock,
            OsSecretRng,
        ),
    };
    Ok(Router::new()
        .route("/quoted-items", post(create_quoted_item::<C>))
        .with_state(Arc::new(state)))
}

async fn item_jobs(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type = 'item.created'")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for replay verification"]
async fn a_recorded_request_replays_to_the_same_hash() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let fixture = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let pool = PgPool::connect(fixture.owner_connection_url().ok_or("missing owner URL")?).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream = Url::parse(&format!("http://{}/rate", listener.local_addr()?))?;
    let routes = Router::new().route("/rate", get(|| async { Json(json!({ "rate": "1.25" })) }));
    let server = tokio::spawn(async move { axum::serve(listener, routes).await });

    let directory = tempfile::tempdir()?;
    let config = CaptureConfig {
        capture: true,
        directory: directory.path().to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        ..CaptureConfig::default()
    };
    let capture = CaptureLayer::from_config(&config, Environment::Testing)?.ok_or("capture off")?;
    let redactor = capture.redactor().clone();
    let request = Request::post("/quoted-items")
        .header("content-type", "application/json")
        .header(CAPTURE_HEADER, "1")
        .body(Body::from(json!({ "name": "recorded" }).to_string()))?;
    let clock = CapturedClock(SystemClock);
    let response = app(&pool, &upstream, EgressTransport::Live, clock)?
        .layer(capture)
        .oneshot(request)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    server.abort();
    assert!(server.await.is_err_and(|error| error.is_cancelled()));

    let file = std::fs::read_dir(directory.path())?
        .next()
        .ok_or("no cassette")??;
    let cassette = replay::load(&file.path(), &redactor)?;
    assert_eq!((cassette.egress().count(), cassette.jobs().count()), (1, 1));
    assert_eq!(item_jobs(&pool).await?, 1);

    let mut build_error = None;
    let outcome = replay::run(&cassette, &redactor, |setup| {
        app(&pool, &upstream, setup.transport, setup.clock).unwrap_or_else(|error| {
            build_error = Some(error);
            Router::new()
        })
    })
    .await?;
    assert!(build_error.is_none(), "{build_error:?}");
    assert!(outcome.matches(), "{outcome:?}");
    assert_eq!(item_jobs(&pool).await?, 2);
    Ok(())
}
