use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode{% if context.auth_enabled %}, header{% endif %}},
{% if context.auth_enabled %}    response::Response,
{% endif %}};
{% if context.auth_enabled %}use baukit_auth::{AuthState, OidcConfig, OidcVerifier};
use baukit_config::{DatabaseConfig, HttpConfig, LiveSecret, Secret};
{% else %}use baukit_config::{DatabaseConfig, LiveSecret, Secret};
{% endif %}use baukit_ops::TrafficGate;
use baukit_test::{PostgresMigrationOwner, PostgresTestContainer, PostgresTestOptions};
use sqlx::PgPool;
use tower::ServiceExt as _;

{% if context.auth_enabled %}use crate::support::{
    erasure::erasure_api,
    ports::{self, InMemoryPorts},
    telemetry::{prometheus_handle, service_info},
};
{% else %}use crate::support::telemetry::{prometheus_handle, service_info};
{% endif %}
{% if context.auth_enabled %}use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::router;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::InMemoryUserRepository;
{% else %}use {{ context.app_crate }}_api::{ApiPorts, ApiState, routes};
{% endif %}use {{ context.app_crate }}_bin::operations_router;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_services::ItemService;
{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
const OWNER: &str = "outage-owner";
{% if context.auth_enabled %}const AUDIENCE: &str = "{{ context.app_name }}-backend";
const SESSION_LIFETIME: Duration = Duration::from_secs(300);
{% endif %}const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
/// The API answers within the pool queue timeout plus this slack while PostgreSQL is down.
const ANSWER_SLACK: Duration = Duration::from_secs(3);
const RECOVERY_BUDGET: Duration = Duration::from_secs(30);
const LATE_START_DELAY: Duration = Duration::from_secs(5);
const STARTUP_BUDGET: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(250);
{% if not context.auth_enabled %}
/// The Postgres item repository the outage test serves the API from.
enum PostgresPorts {}

impl ApiPorts for PostgresPorts {
    type Items = PostgresItemRepository;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
}
{% endif %}
async fn start_postgres() -> Result<PostgresTestContainer, Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    // Stops and restarts the server, so it cannot share one.
    Ok(PostgresTestOptions::new()
        .with_own_container()
        .with_stable_host_port()
        .with_migrations(migrations)
        .with_migration_owner(PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %})
        .start()
        .await?)
}

fn database_config(postgres: &PostgresTestContainer) -> Result<DatabaseConfig, Box<dyn Error>> {
    let url = postgres.owner_connection_url().ok_or("missing owner URL")?;
    Ok(DatabaseConfig {
        url: LiveSecret::fixed(Secret::new(url.to_owned())),
        min_connections: 0,
        acquire_timeout: ACQUIRE_TIMEOUT,
        ..DatabaseConfig::default()
    })
}

fn ops_router(pool: &PgPool) -> Result<Router, Box<dyn Error>> {
    let service = ItemService::new(
        Arc::new(PostgresItemRepository::new(pool.clone())),
        SystemClock,
        OsSecretRng,
    );
    let (router, _readiness) = operations_router(
        service,
        service_info().telemetry_identity().clone(),
        prometheus_handle()?,
        baukit_ops::ExemplarStore::new(&[]),
        TrafficGate::new(),
    )?;
    Ok(router)
}

async fn status(router: &Router, path: &str) -> Result<StatusCode, Box<dyn Error>> {
    let response = router
        .clone()
        .oneshot(Request::get(path).body(Body::empty())?)
        .await?;
    Ok(response.status())
}

{% if context.auth_enabled %}/// Calls a signed-in route of the API. Its profile check reads `pool` before the handler runs.
async fn signed_in_call(pool: &PgPool) -> Result<Response, Box<dyn Error>> {
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = OidcVerifier::discover(OidcConfig::new(issuer.issuer(), AUDIENCE)?).await?;
    let api = router(
        ApiState::<InMemoryPorts> {
            items: ports::sim_item_service(Arc::new(InMemoryItemRepository::new())),
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::new(verifier.into()),
            erasure: erasure_api(pool.clone())?,
            consent: ports::test_consent()?,
        },
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let session = issuer.issue_session(OWNER, AUDIENCE, SESSION_LIFETIME)?;
    let request = Request::get("/items")
        .header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(session.access_token())?,
        )
        .body(Body::empty())?;
    Ok(api.oneshot(request).await?)
}

{% endif %}async fn wait_for_ready(router: &Router) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(RECOVERY_BUDGET, async {
        while status(router, "/readyz").await? != StatusCode::OK {
            tokio::time::sleep(POLL).await;
        }
        Ok::<_, Box<dyn Error>>(())
    })
    .await
    .map_err(|_| "readiness did not recover")?
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; stops PostgreSQL under a live pool"]
async fn a_postgres_outage_fails_readiness_and_recovers_without_a_restart()
-> Result<(), Box<dyn Error>> {
    let postgres = start_postgres().await?;
    let database = database_config(&postgres)?;
    let pool = baukit_ops::connect_with_backoff(&database, STARTUP_BUDGET).await?;
    let ops = ops_router(&pool)?;
    let service = ItemService::new(
        Arc::new(PostgresItemRepository::new(pool.clone())),
        SystemClock,
        OsSecretRng,
    );
    assert_eq!(status(&ops, "/readyz").await?, StatusCode::OK);

    postgres.fault()?.stop().await?;
    assert_eq!(status(&ops, "/healthz").await?, StatusCode::OK);
    assert_eq!(
        status(&ops, "/readyz").await?,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let started = tokio::time::Instant::now();
    let outage = service.list(OWNER).await;
    assert!(outage.is_err(), "a stopped database must fail the request");
    assert!(
        started.elapsed() <= ACQUIRE_TIMEOUT + ANSWER_SLACK,
        "the request must fail within the pool queue timeout"
    );
{% if context.auth_enabled %}    let response = signed_in_call(&pool).await?;
{% else %}    let api = routes(ApiState::<PostgresPorts> {
        items: service.clone(),
    });
    let response = api
        .oneshot(Request::get("/items").body(Body::empty())?)
        .await?;
{% endif %}    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        response
            .headers()
            .contains_key(axum::http::header::RETRY_AFTER),
        "a 503 must name Retry-After"
    );
    assert!(
        response
            .headers()
            .contains_key(baukit_http::X_BAUKIT_UNAVAILABLE_SCOPE),
        "clients must hold back every route while the database is down"
    );

    postgres.fault()?.start().await?;
    wait_for_ready(&ops).await?;
    assert!(service.list(OWNER).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; starts PostgreSQL after the API connects"]
async fn the_api_waits_for_a_late_postgres_and_turns_ready() -> Result<(), Box<dyn Error>> {
    let postgres = start_postgres().await?;
    let database = database_config(&postgres)?;
    postgres.fault()?.stop().await?;

    let connect =
        tokio::spawn(
            async move { baukit_ops::connect_with_backoff(&database, STARTUP_BUDGET).await },
        );
    tokio::time::sleep(LATE_START_DELAY).await;
    assert!(
        !connect.is_finished(),
        "the API must keep waiting for PostgreSQL"
    );
    postgres.fault()?.start().await?;

    let pool = connect.await??;
    wait_for_ready(&ops_router(&pool)?).await
}
