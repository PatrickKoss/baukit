#![cfg(feature = "log-level")]

use std::{
    fs, io,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header::RETRY_AFTER},
};
use baukit_audit::{AuditAction, AuditError, AuditEvents, RecordedAction, RecordingAuditEvents};
use baukit_config::{ConfigLoader, Environment, LiveSecret, PollOutcome, Secret};
use baukit_ops::log_level::{
    ADMIN_PRINCIPAL, LOG_LEVEL_PATH, MAX_BODY_BYTES, audited_log_level_router, log_level_router,
};
use baukit_telemetry::LogLevelControl;
use tower::ServiceExt as _;
use tracing::{
    Dispatch,
    subscriber::{DefaultGuard, NoSubscriber},
};
use tracing_subscriber::{Registry, fmt::MakeWriter, layer::SubscriberExt as _};

const TOKEN: &str = "ops-admin-token-value";
const BASE_FILTER: &str = "info";
const RESPONSE_LIMIT: usize = 4096;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn take(&self) -> String {
        let mut bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&std::mem::take(&mut *bytes)).into_owned()
    }
}

impl io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'writer> MakeWriter<'writer> for Logs {
    type Writer = Self;

    fn make_writer(&'writer self) -> Self::Writer {
        self.clone()
    }
}

struct Harness {
    router: Router,
    logs: Logs,
    _guard: DefaultGuard,
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone)]
struct FailingAuditEvents;

impl AuditEvents for FailingAuditEvents {
    async fn record(
        &self,
        _action: AuditAction<'_>,
        _at: jiff::Timestamp,
    ) -> Result<(), AuditError> {
        Err(AuditError::Store(Box::new(io::Error::other(
            "audit store is down",
        ))))
    }
}

fn fixed_token() -> LiveSecret {
    LiveSecret::fixed(Secret::new(TOKEN.to_owned()))
}

fn harness() -> TestResult<Harness> {
    harness_with(|control| log_level_router(control, fixed_token()))
}

fn harness_with(router: impl FnOnce(LogLevelControl) -> Router) -> TestResult<Harness> {
    static SECOND_DISPATCHER: OnceLock<Dispatch> = OnceLock::new();
    SECOND_DISPATCHER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
    let (filter, control) = LogLevelControl::reloadable(BASE_FILTER)?;
    let logs = Logs::default();
    let subscriber = Registry::default().with(filter).with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(logs.clone()),
    );
    let guard = tracing::dispatcher::set_default(&Dispatch::new(subscriber));
    Ok(Harness {
        router: router(control),
        logs,
        _guard: guard,
    })
}

impl Harness {
    async fn put(
        &self,
        authorization: Option<&str>,
        body: String,
    ) -> TestResult<(StatusCode, String)> {
        let (status, _, body) = self.put_for_headers(authorization, body).await?;
        Ok((status, body))
    }

    async fn put_for_headers(
        &self,
        authorization: Option<&str>,
        body: String,
    ) -> TestResult<(StatusCode, HeaderMap, String)> {
        let mut request = Request::put(LOG_LEVEL_PATH).header("content-type", "application/json");
        if let Some(authorization) = authorization {
            request = request.header("authorization", authorization);
        }
        let request = request.body(Body::from(body))?;
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), RESPONSE_LIMIT).await?;
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    async fn raise(&self, filter: &str, ttl_seconds: u64) -> TestResult<(StatusCode, String)> {
        self.put(
            Some(&format!("Bearer {TOKEN}")),
            format!(r#"{{"filter":"{filter}","ttlSeconds":{ttl_seconds}}}"#),
        )
        .await
    }

    fn emit_debug_lines(&self) -> String {
        tracing::debug!(target: "orders", "orders debug line");
        tracing::debug!(target: "billing", "billing debug line");
        self.logs.take()
    }
}

async fn let_the_revert_run(elapsed: Duration) {
    tokio::task::yield_now().await;
    tokio::time::advance(elapsed).await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn raising_one_target_logs_its_debug_lines_only_until_the_ttl_ends() -> TestResult {
    let harness = harness()?;
    assert_eq!(harness.emit_debug_lines(), "");

    let (status, body) = harness.raise("orders=debug", 1).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""filter":"orders=debug""#), "{body}");
    assert!(body.contains(r#""ttlSeconds":1"#), "{body}");
    let raised = harness.logs.take();
    assert_eq!(raised.matches("log level raised").count(), 1, "{raised}");
    assert!(raised.contains("principal=\"ops-admin-token\""), "{raised}");
    assert!(raised.contains("filter=orders=debug"), "{raised}");
    assert!(!raised.contains(TOKEN), "{raised}");

    let during = harness.emit_debug_lines();
    assert!(during.contains("orders debug line"), "{during}");
    assert!(!during.contains("billing debug line"), "{during}");

    let_the_revert_run(Duration::from_millis(1_001)).await;
    let reverted = harness.logs.take();
    assert!(reverted.contains("log level reverted"), "{reverted}");
    assert_eq!(harness.emit_debug_lines(), "");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_second_put_replaces_the_override_and_restarts_the_timer() -> TestResult {
    let harness = harness()?;
    assert_eq!(harness.raise("orders=debug", 60).await?.0, StatusCode::OK);
    assert_eq!(harness.raise("billing=debug", 2).await?.0, StatusCode::OK);
    harness.logs.take();

    let during = harness.emit_debug_lines();
    assert!(!during.contains("orders debug line"), "{during}");
    assert!(during.contains("billing debug line"), "{during}");

    let_the_revert_run(Duration::from_secs(2)).await;
    harness.logs.take();
    assert_eq!(harness.emit_debug_lines(), "");

    let_the_revert_run(Duration::from_secs(60)).await;
    assert_eq!(
        harness.logs.take(),
        "",
        "the replaced override's timer was cancelled"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn callers_without_the_admin_token_are_denied_and_change_nothing() -> TestResult {
    let harness = harness()?;
    let body = r#"{"filter":"orders=debug","ttlSeconds":60}"#;
    for authorization in [
        None,
        Some("Bearer wrong-token"),
        Some(TOKEN),
        Some("Basic b3BzOmFkbWlu"),
    ] {
        let (status, headers, response) = harness
            .put_for_headers(authorization, body.to_owned())
            .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{authorization:?}");
        assert_eq!(headers["www-authenticate"], "Bearer", "{authorization:?}");
        assert!(response.contains("unauthenticated"), "{response}");
    }
    assert_eq!(harness.emit_debug_lines(), "");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn invalid_filters_lifetimes_and_bodies_are_refused() -> TestResult {
    let harness = harness()?;
    for (filter, ttl) in [
        ("orders=loud", 60),
        ("rmcp=trace", 60),
        ("", 60),
        ("orders=debug", 0),
        ("orders=debug", 3_601),
    ] {
        let (status, body) = harness.raise(filter, ttl).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{filter} {ttl}: {body}");
    }
    let (status, _) = harness
        .put(
            Some(&format!("Bearer {TOKEN}")),
            r#"{"level":"debug"}"#.to_owned(),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let oversized = format!(
        r#"{{"filter":"orders=debug","pad":"{}"}}"#,
        "x".repeat(MAX_BODY_BYTES)
    );
    let (status, _) = harness
        .put(Some(&format!("Bearer {TOKEN}")), oversized)
        .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(harness.emit_debug_lines(), "");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_default_ttl_applies_when_none_is_given() -> TestResult {
    let harness = harness()?;
    let (status, body) = harness
        .put(
            Some(&format!("Bearer {TOKEN}")),
            r#"{"filter":"orders=debug"}"#.to_owned(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""ttlSeconds":300"#), "{body}");
    let_the_revert_run(Duration::from_secs(299)).await;
    harness.logs.take();
    assert!(harness.emit_debug_lines().contains("orders debug line"));
    let_the_revert_run(Duration::from_secs(1)).await;
    harness.logs.take();
    assert_eq!(harness.emit_debug_lines(), "");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotated_token_replaces_the_old_one_on_the_next_request() -> TestResult {
    let secrets = tempfile::tempdir()?;
    let token_file = secrets.path().join("LOG_APP__OPS__ADMIN_TOKEN");
    fs::write(&token_file, TOKEN)?;
    let (config, reloader) = ConfigLoader::new("log-app", Environment::Local)?
        .without_local_file()
        .without_dotenv()
        .secrets_dir(secrets.path())
        .load_reloadable::<()>()?;
    let token = config.ops.admin_token.ok_or("no admin token loaded")?;
    let harness = harness_with(|control| log_level_router(control, token))?;
    assert_eq!(harness.raise("orders=debug", 60).await?.0, StatusCode::OK);

    fs::write(&token_file, "rotated-token")?;
    assert!(matches!(reloader.poll(), PollOutcome::Changed(_)));

    let body = r#"{"filter":"orders=debug"}"#;
    let (status, _) = harness
        .put(Some("Bearer rotated-token"), body.to_owned())
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = harness.raise("orders=debug", 60).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_accepted_change_records_one_config_changed_event() -> TestResult {
    let audit = RecordingAuditEvents::new();
    let harness =
        harness_with(|control| audited_log_level_router(control, fixed_token(), audit.clone()))?;

    let (status, body) = harness.raise("orders=debug", 60).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        audit.actions(),
        vec![RecordedAction {
            event_type: "config_changed",
            accounts: vec![ADMIN_PRINCIPAL.to_owned()],
        }]
    );
    assert!(harness.emit_debug_lines().contains("orders debug line"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn refused_requests_record_nothing() -> TestResult {
    let audit = RecordingAuditEvents::new();
    let harness =
        harness_with(|control| audited_log_level_router(control, fixed_token(), audit.clone()))?;

    assert_eq!(
        harness.raise("orders=loud", 60).await?.0,
        StatusCode::BAD_REQUEST
    );
    let (status, _) = harness
        .put(
            Some("Bearer wrong-token"),
            r#"{"filter":"orders=debug"}"#.to_owned(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(audit.actions(), Vec::new());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_failing_audit_log_answers_503_and_keeps_the_filter() -> TestResult {
    let harness = harness_with(|control| {
        audited_log_level_router(control, fixed_token(), FailingAuditEvents)
    })?;

    let (status, headers, body) = harness
        .put_for_headers(
            Some(&format!("Bearer {TOKEN}")),
            r#"{"filter":"orders=debug","ttlSeconds":60}"#.to_owned(),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(headers[RETRY_AFTER], "5");
    assert!(body.contains("audit_unavailable"), "{body}");
    let logs = harness.logs.take();
    assert!(!logs.contains("log level raised"), "{logs}");
    assert_eq!(harness.emit_debug_lines(), "");
    Ok(())
}
