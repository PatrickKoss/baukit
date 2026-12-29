//! What every suite route answers while the database is unreachable and while a statement is wrong.

use std::{collections::BTreeSet, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use baukit_core::error_text::database_error_without_values;
use baukit_ratelimit::{InMemoryRateLimitStore, RateLimitStore};
use baukit_suite::{
    adapters::{
        http::SuiteOpenApi, peer::ReqwestSuitePeerClient, postgres::PostgresSuiteLinkStore,
    },
    compose::{NoSuiteErasure, PostgresSuite, SuiteSettings},
    config::SuiteConfig,
    domain::{PeerUrls, SuiteEvent, SuiteLink},
    ports::{
        SuiteErasureLinks, SuiteErasureNotifier, SuiteIdentity, SuiteIdentitySource,
        SuiteProfileRevoker, SuiteReplaySource, SuiteStoreError,
    },
    services::{NoSuiteApplier, SuiteErasureNotificationService, SuiteUser},
};
use baukit_test::{
    RefusingPort, TraceCapture, assert_failure_logged_once, rejected_value_error, start_postgres,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, postgres::PgPoolOptions};
use tower::ServiceExt as _;
use utoipa::OpenApi as _;
use uuid::Uuid;

use crate::system_scope::InSystemScope as _;

const PEERS: &str = include_str!("../../../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const LINK_ID: &str = "01999999-9999-7999-8999-999999999990";
/// The routes whose first statement is a write for the signed-in account.
const ROUTES_THAT_WRITE_FIRST: [&str; 3] = [
    "PATCH /suite/links/{id}",
    "POST /suite/authorizations",
    "POST /suite/links/{id}/reenable",
];
const ANSWERED_WITHOUT_DATABASE: [(&str, &str); 1] = [("POST", "/suite/authorizations/deny")];

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) struct Unused;

impl SuiteIdentitySource for Unused {
    async fn identity(&self, _: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        Err(SuiteStoreError::NotFound)
    }

    async fn identity_in_transaction(
        &self,
        _: &mut PgConnection,
        _: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        Err(SuiteStoreError::NotFound)
    }
}

impl SuiteReplaySource for Unused {
    async fn replay_since(
        &self,
        _: &mut PgConnection,
        _: Uuid,
        _: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

pub(crate) type FailingSuite<L> = PostgresSuite<
    Unused,
    Unused,
    NoSuiteApplier,
    NoSuiteErasure,
    NoSuiteErasure,
    ReqwestSuitePeerClient,
    L,
>;

pub(crate) fn router(own: &str, peer: &str, pool: PgPool) -> TestResult<Router> {
    let suite = suite(own, peer, pool, Arc::new(InMemoryRateLimitStore::default()))?;
    Ok(suite.router(suite.api()))
}

pub(crate) fn suite<L: RateLimitStore + Clone>(
    own: &str,
    peer: &str,
    pool: PgPool,
    limiter: L,
) -> TestResult<FailingSuite<L>> {
    let mut config = SuiteConfig::default();
    config.public_api_url = Some(format!("https://{own}.example/api/v1"));
    config.public_web_url = Some(format!("https://{own}.example"));
    config.peers.insert(
        peer.into(),
        PeerUrls::new(
            format!("https://{peer}.example/api/v1"),
            format!("https://{peer}.example"),
        ),
    );
    let keys = crate::ring::postgres_keys(&pool)?;
    let settings = SuiteSettings::new(own, PEERS, CATALOG, &config, Some(keys))?;
    Ok(PostgresSuite::builder(pool, settings, limiter)
        .identity(Arc::new(Unused))
        .replay(Arc::new(Unused))
        .build()?)
}

fn documented_operations() -> TestResult<BTreeSet<(String, String)>> {
    let document = serde_json::to_value(SuiteOpenApi::openapi())?;
    let paths = document["paths"].as_object().ok_or("no paths")?;
    Ok(paths
        .iter()
        .flat_map(|(path, item)| {
            let methods = item.as_object().into_iter().flat_map(|item| item.keys());
            methods.map(|method| (method.to_uppercase(), path.clone()))
        })
        .filter(|(method, path)| {
            !ANSWERED_WITHOUT_DATABASE.contains(&(method.as_str(), path.as_str()))
        })
        .collect())
}

fn query(path: &str) -> &'static str {
    match path {
        "/suite/links/callback" => "?state=state&code=code&from=beta",
        "/suite/authorizations/preview" => "?client=beta",
        _ => "",
    }
}

fn body(method: &str, path: &str) -> Value {
    match (method, path) {
        ("POST", "/suite/links") => json!({
            "peerApp": "beta",
            "returnUrl": "https://alpha.example/suite/linked",
            "stateNonce": "nonce",
        }),
        ("POST", "/suite/links/requests/{id}/complete") => json!({ "code": TOKEN }),
        ("POST", "/suite/links/{id}/replay") => {
            let today = jiff::tz::Offset::UTC
                .to_datetime(jiff::Timestamp::now())
                .date();
            json!({ "since": today })
        }
        ("PATCH", _) => json!({ "shareXp": true }),
        ("POST", "/suite/authorizations") => json!({
            "client": "beta",
            "state": TOKEN,
            "codeChallenge": TOKEN,
        }),
        ("POST", "/suite/links/exchange") => json!({
            "client": "beta",
            "code": TOKEN,
            "codeVerifier": TOKEN,
            "initiatorLinkId": LINK_ID,
            "linkSecret": TOKEN,
            "initiatorSubject": "peer-subject",
        }),
        _ => json!({}),
    }
}

fn request(method: &str, path: &str) -> TestResult<Request<Body>> {
    let uri = ["{id}", "{linkId}", "{remoteLinkId}"]
        .iter()
        .fold(path.to_owned(), |uri, name| uri.replace(name, LINK_ID))
        + query(path);
    let mut request = Request::builder()
        .method(method.parse::<Method>()?)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-suite-source", "beta")
        .header("x-suite-delivery-id", LINK_ID)
        .header(
            "x-suite-timestamp",
            jiff::Timestamp::now().as_second().to_string(),
        )
        .header("x-suite-signature", format!("v1={}", "0".repeat(64)))
        .body(Body::from(body(method, path).to_string()))?;
    let extensions = request.extensions_mut();
    extensions.insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
    extensions.insert(SuiteUser {
        id: Uuid::nil(),
        suite_subject: None,
        display_name: None,
    });
    Ok(request)
}

struct Answer {
    operation: String,
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

async fn answers(router: &Router) -> TestResult<Vec<Answer>> {
    answers_as_mounted(router).in_system_scope().await
}

async fn answers_as_mounted(router: &Router) -> TestResult<Vec<Answer>> {
    let mut answers = Vec::new();
    for (method, path) in documented_operations()? {
        let response = router.clone().oneshot(request(&method, &path)?).await?;
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await?;
        answers.push(Answer {
            operation: format!("{method} {path}"),
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&body)?,
        });
    }
    Ok(answers)
}

fn wrong(answers: &[Answer], expected: impl Fn(&Answer) -> bool) -> Vec<String> {
    answers
        .iter()
        .filter(|answer| !expected(answer))
        .map(|answer| {
            format!(
                "{} {} {}",
                answer.operation, answer.status, answer.body["error"]
            )
        })
        .collect()
}

#[tokio::test]
async fn an_unreachable_database_asks_the_client_of_every_route_to_retry() -> TestResult {
    let down = RefusingPort::new()?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy(&format!("postgres://suite:suite@{}/suite", down.address()))?;
    let answers = answers(&router("alpha", "beta", pool)?).await?;
    let wrong = wrong(&answers, |answer| {
        answer.status == StatusCode::SERVICE_UNAVAILABLE
            && answer
                .headers
                .get(header::RETRY_AFTER)
                .is_some_and(|after| after == "5")
            && answer
                .headers
                .get("x-baukit-unavailable-scope")
                .is_some_and(|scope| scope == "service")
            && answer.body["error"]["code"] == "suite_unavailable"
            && answer.body["error"]["message"] == "Suite is temporarily unavailable"
    });
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

#[tokio::test]
async fn only_the_routes_of_an_account_need_a_write_fence() -> TestResult {
    let down = RefusingPort::new()?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy(&format!("postgres://suite:suite@{}/suite", down.address()))?;
    let capture = TraceCapture::install();
    let answers = answers_as_mounted(&router("alpha", "beta", pool)?).await?;
    let refused: Vec<_> = answers
        .iter()
        .filter(|answer| answer.status == StatusCode::INTERNAL_SERVER_ERROR)
        .map(|answer| answer.operation.as_str())
        .collect();
    assert_eq!(refused, ROUTES_THAT_WRITE_FIRST);
    let wrong = wrong(&answers, |answer| {
        ROUTES_THAT_WRITE_FIRST.contains(&answer.operation.as_str())
            || answer.status == StatusCode::SERVICE_UNAVAILABLE
    });
    assert!(wrong.is_empty(), "{wrong:#?}");
    let logged = capture
        .log_lines()
        .into_iter()
        .filter(|line| line["level"] == "ERROR")
        .filter(|line| {
            line.to_string()
                .contains("fenced write outside a write fence")
        })
        .count();
    assert_eq!(logged, ROUTES_THAT_WRITE_FIRST.len());
    Ok(())
}

#[tokio::test]
#[ignore = "integration: needs docker"]
async fn a_statement_the_database_refuses_is_a_fault_of_the_service() -> TestResult {
    let without_tables = start_postgres().await?;
    let pool = PgPool::connect(without_tables.connection_url()).await?;
    let answers = answers(&router("alpha", "beta", pool)?).await?;
    let wrong = wrong(&answers, |answer| {
        answer.status == StatusCode::INTERNAL_SERVER_ERROR
            && !answer.headers.contains_key(header::RETRY_AFTER)
            && answer.body["error"]["message"] == "Internal server error"
    });
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

#[test]
fn a_store_error_has_the_sqlstate_and_no_value_of_a_row() {
    let value = "a private note";
    let rejected = SuiteStoreError::from(rejected_value_error(value));
    assert!(matches!(rejected, SuiteStoreError::Storage(_)));
    assert!(
        rejected.to_string().contains("SQLSTATE 22P02"),
        "{rejected}"
    );
    let unreadable = SuiteStoreError::from(sqlx::Error::Decode(value.into()));
    assert!(matches!(unreadable, SuiteStoreError::InvalidData(_)));
    for error in [rejected, unreadable] {
        assert!(!format!("{error} {error:?}").contains(value), "{error:?}");
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_that_gets_no_owner_lock_returns_the_error_of_postgres() -> TestResult {
    let database = start_postgres().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    let mut erasure = pool.begin().await?;
    sqlx::raw_sql("SET LOCAL lock_timeout = '50ms'")
        .execute(&mut *erasure)
        .await?;
    let owner = Uuid::now_v7();
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("baukit_suite.owner:{owner}"))
        .execute(&mut *holder)
        .await?;

    let refused = PostgresSuiteLinkStore::new(pool.clone())
        .erase_owner(&mut erasure, owner)
        .await;

    let refused = refused.err().ok_or("the erasure passed a held lock")?;
    assert_eq!(database_error_without_values(&refused), "SQLSTATE 55P03");
    Ok(())
}

struct RefusedLinks;

impl SuiteErasureLinks for RefusedLinks {
    async fn links_for_erasure(&self, _: &str) -> Result<Vec<SuiteLink>, SuiteStoreError> {
        Err(rejected_value_error("a private note").into())
    }
}

struct NoRevokes;

impl SuiteProfileRevoker for NoRevokes {
    async fn revoke_before_erasure(&self, _: &[SuiteLink]) {}
}

#[tokio::test]
async fn a_failed_link_lookup_before_an_erasure_logs_its_cause_once() {
    let notifier =
        SuiteErasureNotificationService::new(Arc::new(RefusedLinks), Arc::new(NoRevokes));
    let capture = TraceCapture::install();
    notifier.notify_before_erasure("alice").await;
    assert_failure_logged_once(&capture, "a private note");
}
