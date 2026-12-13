use std::{
    error::Error,
    net::Ipv4Addr,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU16, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use baukit_config::{Environment, LiveSecret, Secret};
use baukit_erasure::{ErasureHashKeys, test_support::test_root_key};
use baukit_ops::{OpsRouter, ReadinessRegistry};
use baukit_runtime::{ProcessKind, ServiceInfo, ShutdownToken, TaskSupervisor, build_info};
use baukit_telemetry::{PrometheusHandle, TelemetryBuilder};
use serde_json::Value;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::AuthConfig;
use {{ context.app_crate }}_bin::AuthProvider;
use {{ context.app_crate }}_bin::identity_erasure;
use {{ context.app_crate }}_bin::register_identity_provider_readiness;

type TestError = Box<dyn Error>;

const PROBE_INTERVAL: Duration = Duration::from_millis(10);
const WAIT: Duration = Duration::from_secs(10);
const DRAIN: Duration = Duration::from_secs(5);
const READYZ_CALLS: usize = 5;

fn service_info() -> ServiceInfo {
    let build = build_info!();
    ServiceInfo::new("readiness", ProcessKind::Api, build, Environment::Local)
}

/// Telemetry installs process-global recorders, so every test in this binary shares one handle.
static PROMETHEUS: LazyLock<Result<PrometheusHandle, String>> = LazyLock::new(|| {
    TelemetryBuilder::new(service_info().telemetry_identity().clone())
        .filter("off")
        .init()
        .map(|telemetry| telemetry.prometheus_handle().clone())
        .map_err(|error| error.to_string())
});

/// An identity provider that answers every request with one status and counts the requests.
#[derive(Clone)]
struct Provider {
    status: Arc<AtomicU16>,
    requests: Arc<AtomicUsize>,
}

impl Provider {
    async fn start(status: StatusCode) -> Result<(Self, String), TestError> {
        let provider = Self {
            status: Arc::new(AtomicU16::new(status.as_u16())),
            requests: Arc::default(),
        };
        let answering = provider.clone();
        let app = Router::new().fallback(move || {
            let provider = answering.clone();
            async move {
                provider.requests.fetch_add(1, Ordering::SeqCst);
                StatusCode::from_u16(provider.status.load(Ordering::SeqCst))
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            }
        });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok((provider, base_url))
    }

    fn answers(&self, status: StatusCode) {
        self.status.store(status.as_u16(), Ordering::SeqCst);
    }
}

/// The operations router of one process that probes `base_url` every `interval`.
struct Process {
    operations: Router,
    tasks: TaskSupervisor,
    shutdown: ShutdownToken,
}

impl Process {
    fn start(base_url: String, interval: Duration) -> Result<Self, TestError> {
        let metrics = PROMETHEUS.as_ref().map_err(Clone::clone)?.clone();
        let config = AuthConfig {
            provider: AuthProvider::Clerk,
            identity_admin_base_url: base_url,
            identity_admin_client_secret: Some(LiveSecret::fixed(Secret::new(
                "deletion-api-key".to_owned(),
            ))),
            ..AuthConfig::default()
        };
        let pool = PgPool::connect_lazy("postgres://postgres:postgres@localhost/readiness-test")?;
        let hash_keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
        let (service, _handler) = identity_erasure(pool, &config, Environment::Local, hash_keys)?;
        let readiness = ReadinessRegistry::new();
        let shutdown = ShutdownToken::new(DRAIN);
        let mut tasks = TaskSupervisor::new(shutdown.clone());
        register_identity_provider_readiness(&readiness, service, &mut tasks, &shutdown, interval)?;
        Ok(Self {
            operations: OpsRouter::new(service_info().telemetry_identity().clone(), metrics)
                .with_readiness(readiness)
                .into_router(),
            tasks,
            shutdown,
        })
    }

    async fn readyz(&self) -> Result<(StatusCode, Value), TestError> {
        let request = Request::builder().uri("/readyz").body(Body::empty())?;
        let response = self.operations.clone().oneshot(request).await?;
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((status, serde_json::from_slice(&body)?))
    }

    /// Waits until the probe diagnostic has `status` and `error`, and returns the readiness then.
    async fn readiness_once_probe_is(
        &self,
        status: &str,
        error: Option<&str>,
    ) -> Result<StatusCode, TestError> {
        tokio::time::timeout(WAIT, async {
            loop {
                let (ready, body) = self.readyz().await?;
                let field = |name: &str| {
                    let value = body.pointer("/diagnostics/0")?.get(name)?;
                    value.as_str()
                };
                assert_eq!(field("name"), Some("identity_provider_probe"));
                if field("status") == Some(status) && field("error") == error {
                    return Ok(ready);
                }
                tokio::time::sleep(PROBE_INTERVAL).await;
            }
        })
        .await?
    }

    async fn stop(self) -> Result<(), TestError> {
        self.shutdown.trigger();
        Ok(self.tasks.join().await?)
    }
}

const UNAVAILABLE: Option<&str> = Some("identity provider deletion is unavailable");

#[tokio::test]
async fn a_refused_credential_stops_the_start_and_not_a_ready_process() -> Result<(), TestError> {
    let (provider, base_url) = Provider::start(StatusCode::UNAUTHORIZED).await?;
    let process = Process::start(base_url, PROBE_INTERVAL)?;

    let refused = process.readiness_once_probe_is("fail", UNAVAILABLE).await?;
    assert_eq!(refused, StatusCode::SERVICE_UNAVAILABLE);

    provider.answers(StatusCode::OK);
    let accepted = process.readiness_once_probe_is("pass", None).await?;
    assert_eq!(accepted, StatusCode::OK);

    provider.answers(StatusCode::UNAUTHORIZED);
    let rotated = process.readiness_once_probe_is("fail", UNAVAILABLE).await?;
    assert_eq!(rotated, StatusCode::OK);
    process.stop().await
}

#[tokio::test]
async fn readiness_requests_reuse_the_probe_result() -> Result<(), TestError> {
    let (provider, base_url) = Provider::start(StatusCode::OK).await?;
    let process = Process::start(base_url, WAIT * 6)?;
    process.readiness_once_probe_is("pass", None).await?;
    for _ in 0..READYZ_CALLS {
        assert_eq!(process.readyz().await?.0, StatusCode::OK);
    }
    assert_eq!(provider.requests.load(Ordering::SeqCst), 1);
    process.stop().await
}
