//! Two apps link over HTTP and write one SuiteLink trace.
#![cfg(feature = "trace-validation")]

use std::{collections::BTreeMap, error::Error, path::Path, sync::Arc};

use axum::{Extension, Router};
use baukit_ratelimit::InMemoryRateLimitStore;
use baukit_suite::{
    adapters::postgres::{
        SUITE_DELIVERY_PROBES_MIGRATION_SQL, SUITE_LOCK_ORDER_MIGRATION_SQL, SUITE_MIGRATION_SQL,
        SUITE_RECORD_IDS_MIGRATION_SQL, SUITE_RUNTIME_MIGRATION_SQL,
        SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    },
    compose::{PostgresSuite, SuiteSettings},
    config::SuiteConfig,
    domain::{PeerUrls, SuiteEvent},
    ports::{SuiteIdentity, SuiteIdentitySource, SuiteReplaySource, SuiteStoreError},
    services::{SuiteLinkTrace, SuiteUser},
};
use baukit_trace::TRACE_DIR_ENV;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

#[path = "support/ring.rs"]
mod ring;
#[path = "support/system_scope.rs"]
mod system_scope;
use system_scope::system_scope;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PEERS: &str = include_str!("../../../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");
const TRACESTATE: &str = "tracestate";
const CLOCK_HEADER: &str = "baukit-trace-clock";
const OTHER_APPROVALS: usize = 5;
/// 32 zero bytes in base64url.
const OTHER_STATE: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

struct OwnerIsSubject;
impl SuiteIdentitySource for OwnerIsSubject {
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        Ok(SuiteIdentity {
            subject: owner.to_string(),
            display_name: None,
        })
    }
    async fn identity_in_transaction(
        &self,
        _: &mut PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        self.identity(owner).await
    }
}
impl SuiteReplaySource for OwnerIsSubject {
    async fn replay_since(
        &self,
        _: &mut PgConnection,
        _: Uuid,
        _: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

async fn database() -> TestResult<(baukit_test::PostgresTestContainer, PgPool)> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
        SUITE_MIGRATION_SQL,
        SUITE_RUNTIME_MIGRATION_SQL,
        SUITE_LOCK_ORDER_MIGRATION_SQL,
        SUITE_RECORD_IDS_MIGRATION_SQL,
        SUITE_DELIVERY_PROBES_MIGRATION_SQL,
        SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    ring::migrate(&pool).await?;
    Ok((container, pool))
}

/// Serves one app for one signed-in user.
fn serve(
    pool: PgPool,
    (own, listener): (&str, TcpListener),
    (peer, peer_url): (&str, &str),
    trace: SuiteLinkTrace,
) -> TestResult<()> {
    let own_url = format!("http://{}", listener.local_addr()?);
    let mut config = SuiteConfig::default();
    config.public_api_url = Some(own_url.clone());
    config.public_web_url = Some(own_url);
    config.allow_loopback = true;
    config
        .peers
        .insert(peer.to_owned(), PeerUrls::new(peer_url, peer_url));
    let keys = ring::postgres_keys(&pool)?;
    let settings = SuiteSettings::new(own, PEERS, CATALOG, &config, Some(keys))?;
    let limiter = Arc::new(InMemoryRateLimitStore::default());
    let suite = PostgresSuite::builder(pool, settings, limiter)
        .identity(Arc::new(OwnerIsSubject))
        .replay(Arc::new(OwnerIsSubject))
        .link_trace(trace)
        .build()?;
    let user = SuiteUser {
        id: Uuid::now_v7(),
        suite_subject: None,
        display_name: None,
    };
    let app: Router = suite
        .router(suite.api())
        .layer(Extension(user))
        .layer(axum::middleware::from_fn(system_scope));
    // Its trace context headers replace the `tracestate` a handler sets.
    let app = baukit_http::layers(app, baukit_http::HttpOptions::default());
    let service = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    Ok(())
}

/// A client that copies each answer's clock into its next request.
struct Client {
    http: reqwest::Client,
    clock: String,
}

impl Client {
    fn new() -> TestResult<Self> {
        let http = baukit_test::test_http_client()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            clock: String::new(),
        })
    }

    async fn send(&mut self, request: reqwest::RequestBuilder) -> TestResult<reqwest::Response> {
        let response = request.header(TRACESTATE, &self.clock).send().await?;
        assert!(response.status().as_u16() < 400, "{}", response.status());
        let clock = response.headers().get(CLOCK_HEADER).ok_or("no clock")?;
        clock.to_str()?.clone_into(&mut self.clock);
        Ok(response)
    }

    async fn post(&mut self, url: String, body: Value) -> TestResult<Value> {
        let request = self.http.post(url).json(&body);
        Ok(self.send(request).await?.json().await?)
    }
}

fn parameters(url: &str) -> TestResult<BTreeMap<String, String>> {
    Ok(Url::parse(url)?.query_pairs().into_owned().collect())
}

fn text<'a>(value: &'a Value, key: &str) -> TestResult<&'a str> {
    let text = value.get(key).and_then(Value::as_str);
    Ok(text.ok_or_else(|| format!("no {key}"))?)
}

fn field(line: &Value, pointer: &str) -> Value {
    line.pointer(pointer).cloned().unwrap_or_default()
}

/// Both apps' lines for the request alpha started, in `seq` order. A `BAUKIT_TRACE_DIR` run also
/// gets them as one trace.
fn merged(dir: &Path) -> TestResult<Vec<Value>> {
    let mut lines: Vec<Value> = Vec::new();
    for app in ["alpha", "beta"] {
        let file = dir.join("SuiteLink").join(format!("{app}-0.ndjson"));
        for line in std::fs::read_to_string(file)?.lines() {
            lines.push(serde_json::from_str(line)?);
        }
    }
    let request = field(lines.first().ok_or("no lines")?, "/args/request");
    lines.retain(|line| field(line, "/args/request") == request);
    lines.sort_by_key(|line| line["seq"].as_u64());
    if let Some(out) = std::env::var_os(TRACE_DIR_ENV).filter(|out| !out.is_empty()) {
        let out = Path::new(&out).join("SuiteLink");
        std::fs::create_dir_all(&out)?;
        let trace: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(out.join("link_trace_http-1.ndjson"), trace)?;
    }
    Ok(lines)
}

/// Moves beta's clock past alpha's, so alpha can only order its lines after beta's answer by
/// reading the clock in it. The client carries no clock.
async fn approve_unrelated_links(
    beta_url: &str,
    authorize: &BTreeMap<String, String>,
) -> TestResult {
    for _ in 0..OTHER_APPROVALS {
        let approve = json!({"client": "alpha", "state": OTHER_STATE, "codeChallenge": authorize["code_challenge"]});
        let mut client = Client::new()?;
        client
            .post(format!("{beta_url}/suite/authorizations"), approve)
            .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn two_apps_write_one_ordered_link_trace() -> TestResult {
    let _capture = baukit_telemetry::testing::TraceCapture::install();
    let dir = tempfile::tempdir()?;
    let (_alpha_container, alpha_pool) = database().await?;
    let (_beta_container, beta_pool) = database().await?;
    let alpha_listener = TcpListener::bind("127.0.0.1:0").await?;
    let beta_listener = TcpListener::bind("127.0.0.1:0").await?;
    let alpha_url = format!("http://{}", alpha_listener.local_addr()?);
    let beta_url = format!("http://{}", beta_listener.local_addr()?);
    let alpha_trace = SuiteLinkTrace::in_dir(dir.path(), "alpha")?;
    let beta_trace = SuiteLinkTrace::in_dir(dir.path(), "beta")?;
    let alpha = ("alpha", alpha_listener);
    let beta = ("beta", beta_listener);
    serve(alpha_pool, alpha, ("beta", &beta_url), alpha_trace.clone())?;
    serve(beta_pool, beta, ("alpha", &alpha_url), beta_trace.clone())?;

    let mut client = Client::new()?;
    let start = json!({"peerApp": "beta", "returnUrl": format!("{alpha_url}/suite/linked"), "stateNonce": "n"});
    let started = client
        .post(format!("{alpha_url}/suite/links"), start)
        .await?;
    let authorize = parameters(text(&started, "authorizeUrl")?)?;
    let approve = json!({"client": "alpha", "state": authorize["state"], "codeChallenge": authorize["code_challenge"]});
    let approved = client
        .post(format!("{beta_url}/suite/authorizations"), approve)
        .await?;
    approve_unrelated_links(&beta_url, &authorize).await?;
    let callback = client.http.get(text(&approved, "redirectUrl")?);
    let answer = client.send(callback).await?;
    let location = parameters(answer.headers()["location"].to_str()?)?;
    let complete = format!(
        "{alpha_url}/suite/links/requests/{}/complete",
        location["request"]
    );
    for _ in 0..2 {
        client
            .post(complete.clone(), json!({"code": location["code"]}))
            .await?;
    }
    alpha_trace.finish().await?;
    beta_trace.finish().await?;

    let lines = merged(dir.path())?;
    assert!(
        lines
            .windows(2)
            .all(|pair| pair[0]["seq"].as_u64() < pair[1]["seq"].as_u64()),
        "{lines:?}"
    );
    let steps: Vec<_> = lines
        .iter()
        .map(|line| {
            assert_eq!(text(&line["args"], "request")?.len(), 64);
            let event = text(line, "event")?.to_owned();
            Ok((event, field(line, "/args/c"), field(line, "/state")))
        })
        .collect::<TestResult<_>>()?;
    let step = |event: &str, completer: Value, state| (event.to_owned(), completer, state);
    assert_eq!(
        steps,
        [
            step("Start", Value::Null, json!({})),
            step("Authorize", Value::Null, json!({})),
            step("CompletePrepare", json!("c1"), json!({})),
            step(
                "ExchangeAtA",
                json!("c1"),
                json!({"link": "Li", "ok": true})
            ),
            step("Persist", json!("c1"), json!({"result": "Li"})),
            step("CompletePrepare", json!("c2"), json!({"result": "Li"})),
        ]
    );
    Ok(())
}
