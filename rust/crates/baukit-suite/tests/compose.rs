use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::{
    body::Body,
    extract::MatchedPath,
    http::{Method, Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::post as route_post,
};
use baukit_ratelimit::{
    InMemoryRateLimitStore, Quota, RateLimitDecision, RateLimitStore, RateLimitStoreError,
};
use baukit_suite::{
    adapters::{http::SuiteOpenApi, public_limit::SuitePublicRateLimit},
    compose::{
        DefaultSuitePeer, NoSuiteErasure, PostgresSuite, PostgresSuiteBuilder, SuiteComposeError,
        SuiteSettings, Unset,
    },
    config::SuiteConfig,
    domain::SuiteEvent,
    ports::{SuiteIdentity, SuiteIdentitySource, SuiteReplaySource, SuiteStoreError},
    services::SuiteUser,
};
use sqlx::{PgConnection, PgPool};
use tower::ServiceExt as _;
use utoipa::OpenApi as _;
use uuid::Uuid;

const PEERS: &str = include_str!("../../../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");
const APP_ID: &str = "alpha";
const PUBLIC_LIMIT: u64 = 3;
const ROUTER_SOURCE: &str = concat!(
    include_str!("../src/adapters/http.rs"),
    include_str!("../src/adapters/peer_calls.rs")
);

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Builder<L> = PostgresSuiteBuilder<
    Unset,
    Unset,
    baukit_suite::services::NoSuiteApplier,
    NoSuiteErasure,
    NoSuiteErasure,
    DefaultSuitePeer,
    L,
>;
type Suite = PostgresSuite<
    NoIdentity,
    NoReplay,
    baukit_suite::services::NoSuiteApplier,
    NoSuiteErasure,
    NoSuiteErasure,
    baukit_suite::adapters::peer::ReqwestSuitePeerClient,
    Arc<InMemoryRateLimitStore>,
>;

struct NoIdentity;
impl SuiteIdentitySource for NoIdentity {
    async fn identity(&self, _owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        Err(SuiteStoreError::NotFound)
    }
    async fn identity_in_transaction(
        &self,
        _connection: &mut PgConnection,
        _owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        Err(SuiteStoreError::NotFound)
    }
}

struct NoReplay;
impl SuiteReplaySource for NoReplay {
    async fn replay_since(
        &self,
        _connection: &mut PgConnection,
        _owner: Uuid,
        _since: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

struct UnavailableStore;
impl RateLimitStore for UnavailableStore {
    async fn check_and_consume(
        &self,
        _key: &str,
        _quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        Err(RateLimitStoreError::new(std::io::Error::other(
            "store unavailable",
        )))
    }
}

fn builder_with<L: RateLimitStore + Clone>(
    limiter: L,
) -> Result<Builder<L>, Box<dyn std::error::Error>> {
    let pool = PgPool::connect_lazy("postgres://suite:suite@127.0.0.1:1/suite")?;
    let settings = SuiteSettings::new(APP_ID, PEERS, CATALOG, &SuiteConfig::default(), None)?;
    Ok(PostgresSuite::builder(pool, settings, limiter))
}

fn builder() -> Result<Builder<Arc<InMemoryRateLimitStore>>, Box<dyn std::error::Error>> {
    builder_with(Arc::new(InMemoryRateLimitStore::default()))
}

fn suite() -> Result<Suite, Box<dyn std::error::Error>> {
    let limit = SuitePublicRateLimit::new()?.with_quota(Quota::new(
        PUBLIC_LIMIT,
        Duration::from_secs(60),
        0,
    )?);
    Ok(builder()?
        .identity(Arc::new(NoIdentity))
        .replay(Arc::new(NoReplay))
        .public_rate_limit(limit)
        .build()?)
}

fn post(uri: &str) -> Result<Request<Body>, axum::http::Error> {
    post_from(uri, std::net::SocketAddr::from(([192, 0, 2, 1], 4000)))
}

fn post_from(uri: &str, peer: std::net::SocketAddr) -> Result<Request<Body>, axum::http::Error> {
    let mut request = post_without_peer(uri)?;
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    Ok(request)
}

fn post_without_peer(uri: &str) -> Result<Request<Body>, axum::http::Error> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
}

#[tokio::test]
async fn public_routes_fail_closed_without_a_peer_address() -> TestResult {
    let suite = suite()?;
    let response = suite
        .router(suite.api())
        .oneshot(post_without_peer("/suite/links/exchange")?)
        .await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

#[tokio::test]
async fn ipv6_clients_in_one_64_share_the_public_bucket() -> TestResult {
    let suite = suite()?;
    let router = suite.router(suite.api());
    let first: std::net::SocketAddr = "[2001:db8:0:1::1]:4000".parse()?;
    let second: std::net::SocketAddr = "[2001:db8:0:1::2]:4000".parse()?;
    statuses(
        &router,
        || post_from("/suite/links/exchange", first),
        PUBLIC_LIMIT,
    )
    .await?;
    let limited = router
        .oneshot(post_from("/suite/links/exchange", second)?)
        .await?;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

async fn statuses(
    router: &axum::Router,
    request: impl Fn() -> Result<Request<Body>, axum::http::Error>,
    count: u64,
) -> Result<Vec<StatusCode>, Box<dyn std::error::Error>> {
    let mut statuses = Vec::new();
    for _ in 0..count {
        statuses.push(router.clone().oneshot(request()?).await?.status());
    }
    Ok(statuses)
}

#[tokio::test]
async fn hammering_exchange_returns_429_with_retry_after() -> TestResult {
    let suite = suite()?;
    let router = suite.router(suite.api());
    let statuses = statuses(&router, || post("/suite/links/exchange"), PUBLIC_LIMIT).await?;
    assert!(
        statuses
            .iter()
            .all(|status| *status != StatusCode::TOO_MANY_REQUESTS)
    );
    let limited = router.oneshot(post("/suite/links/exchange")?).await?;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(limited.headers().contains_key(header::RETRY_AFTER));
    Ok(())
}

#[tokio::test]
async fn unavailable_limiter_rejects_public_routes_by_default() -> TestResult {
    let suite = builder_with(Arc::new(UnavailableStore))?
        .identity(Arc::new(NoIdentity))
        .replay(Arc::new(NoReplay))
        .build()?;
    let response = suite
        .router(suite.api())
        .oneshot(post("/suite/links/exchange")?)
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn public_routes_read_mock_connect_info() -> TestResult {
    let suite = suite()?;
    let router = suite
        .router(suite.api())
        .layer(axum::extract::connect_info::MockConnectInfo(
            std::net::SocketAddr::from(([192, 0, 2, 1], 4000)),
        ));
    let statuses = statuses(
        &router,
        || post_without_peer("/suite/links/exchange"),
        PUBLIC_LIMIT + 1,
    )
    .await?;
    assert!(!statuses.contains(&StatusCode::INTERNAL_SERVER_ERROR));
    assert_eq!(statuses.last(), Some(&StatusCode::TOO_MANY_REQUESTS));
    Ok(())
}

#[tokio::test]
async fn callback_and_revoke_share_the_public_ip_bucket() -> TestResult {
    let suite = suite()?;
    let router = suite.router(suite.api());
    let revoke = format!("/suite/links/{}/revoke", Uuid::nil());
    statuses(&router, || post(&revoke), PUBLIC_LIMIT).await?;
    let mut callback = Request::get("/suite/links/callback").body(Body::empty())?;
    callback
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [192, 0, 2, 1],
            4000,
        ))));
    assert_eq!(
        router.oneshot(callback).await?.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    Ok(())
}

#[tokio::test]
async fn authenticated_and_inbound_routes_skip_the_public_ip_bucket() -> TestResult {
    let suite = suite()?;
    let router = suite.router(suite.api());
    let attempts = PUBLIC_LIMIT * 3;
    let inbound = format!("/suite/inbound/{}", Uuid::nil());
    let inbound = statuses(&router, || post(&inbound), attempts).await?;
    let user = statuses(&router, || post("/suite/authorizations/deny"), attempts).await?;
    assert!(
        inbound
            .iter()
            .chain(&user)
            .all(|status| *status != StatusCode::TOO_MANY_REQUESTS)
    );
    Ok(())
}

#[tokio::test]
async fn a_bad_query_string_is_answered_with_the_error_envelope() -> TestResult {
    let suite = suite()?;
    let router = suite.router(suite.api());
    let mut preview = Request::get("/suite/authorizations/preview").body(Body::empty())?;
    preview.extensions_mut().insert(SuiteUser {
        id: Uuid::nil(),
        suite_subject: None,
        display_name: None,
    });
    let mut callback = Request::get("/suite/links/callback?unknown=1").body(Body::empty())?;
    callback
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [192, 0, 2, 1],
            4000,
        ))));
    for request in [preview, callback] {
        let uri = request.uri().clone();
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["error"]["code"], "validation_failed", "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn a_route_without_a_signed_in_person_asks_for_a_bearer_token() -> TestResult {
    let suite = suite()?;
    let request = Request::get("/suite/links").body(Body::empty())?;
    let response = suite.router(suite.api()).oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    Ok(())
}

#[tokio::test]
async fn a_database_outage_asks_the_client_to_retry() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://suite:suite@127.0.0.1:1/suite")?;
    let settings = SuiteSettings::new(APP_ID, PEERS, CATALOG, &SuiteConfig::default(), None)?;
    let limiter = Arc::new(InMemoryRateLimitStore::default());
    let suite = PostgresSuite::builder(pool, settings, limiter)
        .identity(Arc::new(NoIdentity))
        .replay(Arc::new(NoReplay))
        .build()?;
    let mut request = Request::get("/suite/links").body(Body::empty())?;
    request.extensions_mut().insert(SuiteUser {
        id: Uuid::nil(),
        suite_subject: None,
        display_name: None,
    });
    let response = suite.router(suite.api()).oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
    assert_eq!(response.headers()["x-baukit-unavailable-scope"], "service");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    let body: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(body["error"]["code"], "suite_unavailable");
    Ok(())
}

#[tokio::test]
async fn build_requires_identity_and_replay() -> TestResult {
    let missing = builder()?.replay(Arc::new(NoReplay)).build();
    assert!(matches!(
        missing,
        Err(SuiteComposeError::Missing("identity"))
    ));
    let missing = builder()?.identity(Arc::new(NoIdentity)).build();
    assert!(matches!(missing, Err(SuiteComposeError::Missing("replay"))));
    Ok(())
}

#[tokio::test]
async fn build_takes_share_xp_from_config_unless_overridden() -> TestResult {
    let configured = builder()?
        .identity(Arc::new(NoIdentity))
        .replay(Arc::new(NoReplay))
        .build()?;
    assert!(configured.context.share_xp);
    let overridden = builder()?
        .identity(Arc::new(NoIdentity))
        .replay(Arc::new(NoReplay))
        .share_xp(false)
        .build()?;
    assert!(!overridden.context.share_xp);
    assert!(overridden.erasure.is_none() && overridden.notifier().is_none());
    Ok(())
}

fn mounted_templates() -> BTreeSet<String> {
    ROUTER_SOURCE
        .split(".route(")
        .skip(1)
        .filter_map(|call| call.trim_start().strip_prefix('"')?.split('"').next())
        .map(str::to_owned)
        .collect()
}

fn documented_templates() -> BTreeSet<String> {
    SuiteOpenApi::openapi().paths.paths.into_keys().collect()
}

fn concrete(template: &str) -> String {
    let id = Uuid::nil().to_string();
    template
        .split('/')
        .map(|segment| {
            if segment.starts_with('{') {
                id.as_str()
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn matched_template(request: axum::extract::Request, _next: Next) -> Response {
    match request.extensions().get::<MatchedPath>() {
        Some(path) => path.as_str().to_owned().into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn template_serving(
    router: &axum::Router,
    template: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let request = Request::post(concrete(template)).body(Body::empty())?;
    let response = router
        .clone()
        .layer(axum::middleware::from_fn(matched_template))
        .oneshot(request)
        .await?;
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
    Ok(String::from_utf8(body.to_vec())?)
}

#[tokio::test]
async fn router_templates_match_the_openapi_paths_param_for_param() -> TestResult {
    let documented = documented_templates();
    assert_eq!(mounted_templates(), documented);
    let suite = suite()?;
    let router = suite.router(suite.api());
    for template in &documented {
        assert_eq!(template_serving(&router, template).await?, *template);
    }
    Ok(())
}

#[tokio::test]
async fn template_probe_reports_a_renamed_router_param() -> TestResult {
    let drifted = axum::Router::new().route("/suite/inbound/{id}", route_post(|| async {}));
    assert_eq!(
        template_serving(&drifted, "/suite/inbound/{linkId}").await?,
        "/suite/inbound/{id}"
    );
    let unmounted = template_serving(&drifted, "/suite/peers").await?;
    assert_ne!(unmounted, "/suite/peers");
    Ok(())
}
