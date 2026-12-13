use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use axum::{Router, body::Body, http::Request};
use baukit_config::{ConfigLoader, LiveSecret, Validate, ValidationErrors};
use baukit_core::{DeploymentEnvironment, ProcessKind, ServiceIdentity};
use baukit_ops::OpsRouter;
use baukit_telemetry::PrometheusHandle;
use metrics_exporter_prometheus::PrometheusBuilder;
use serde::{Deserialize, Serialize};
use tower::ServiceExt as _;

use super::*;
use crate::tests_lifecycle_log::capture;

const API_KEY: &str = "RELOAD_APP__API_KEY";
const OLD: &str = "old-key-test-only";
const NEW: &str = "new-key-test-only";
const CHANGED_SERIES: &str = "secret_reloads_total{outcome=\"changed\"}";
const REJECTED_SERIES: &str = "secret_reloads_total{outcome=\"rejected\"}";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct AppConfig {
    #[serde(skip_serializing)]
    api_key: Option<LiveSecret>,
}

impl Validate for AppConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

struct SecretsDir(PathBuf);

impl SecretsDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "baukit-secret-reload-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create secrets directory");
        Self(path)
    }

    fn api_key(&self) -> PathBuf {
        self.0.join(API_KEY)
    }
}

impl Drop for SecretsDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load(directory: &SecretsDir) -> (AppConfig, SecretReloader) {
    let (config, reloader) = ConfigLoader::new("RELOAD_APP", DeploymentEnvironment::Local)
        .expect("configuration loader")
        .without_local_file()
        .without_dotenv()
        .secrets_dir(&directory.0)
        .load_reloadable::<AppConfig>()
        .expect("load configuration");
    (config.product, reloader)
}

fn sample(handle: &PrometheusHandle, series: &str) -> f64 {
    let text = handle.render();
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no {series} in {text}"))
        .parse()
        .expect("sample value")
}

async fn readiness(router: &Router) -> u16 {
    let request = Request::get("/readyz")
        .body(Body::empty())
        .expect("request");
    let response = router.clone().oneshot(request).await.expect("response");
    response.status().as_u16()
}

async fn wait_for_polls(count: u32) {
    tokio::time::sleep(SECRET_RELOAD.interval * count).await;
}

#[tokio::test(start_paused = true)]
async fn a_broken_file_is_one_incident_and_leaves_the_process_ready() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let (logs, _logs_guard) = capture();
    let identity = ServiceIdentity::new(
        "orders",
        ProcessKind::Api,
        "1.2.3",
        "abc1234",
        DeploymentEnvironment::Local,
    );
    let ops = OpsRouter::new(identity, handle.clone()).into_router();
    let directory = SecretsDir::new();
    fs::write(directory.api_key(), OLD).expect("write secret");
    let (config, reloader) = load(&directory);
    let api_key = config.api_key.expect("configured secret");
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let loop_shutdown = shutdown.clone();
    let running = tokio::spawn(async move { reload_secrets(reloader, &loop_shutdown).await });

    tokio::time::sleep(SECRET_RELOAD.interval / 2).await;
    assert_eq!(sample(&handle, REJECTED_SERIES), 0.0);
    assert_eq!(sample(&handle, CHANGED_SERIES), 0.0);
    let last_success = sample(&handle, LAST_SUCCESS_METRIC);
    assert!(last_success > 0.0);

    fs::write(directory.api_key(), "").expect("break secret");
    wait_for_polls(3).await;
    assert_eq!(api_key.current().expose(), OLD);
    assert_eq!(sample(&handle, REJECTED_SERIES), 1.0);
    assert_eq!(sample(&handle, REJECTED_METRIC), 1.0);
    assert_eq!(sample(&handle, LAST_SUCCESS_METRIC), last_success);
    assert_eq!(readiness(&ops).await, 200);
    assert_eq!(logs.text().matches("secret reload rejected").count(), 1);

    fs::remove_file(directory.api_key()).expect("delete secret");
    wait_for_polls(3).await;
    assert_eq!(sample(&handle, REJECTED_SERIES), 2.0);
    assert_eq!(readiness(&ops).await, 200);

    fs::write(directory.api_key(), NEW).expect("repair secret");
    wait_for_polls(3).await;
    assert_eq!(api_key.current().expose(), NEW);
    assert_eq!(sample(&handle, REJECTED_SERIES), 2.0);
    assert_eq!(sample(&handle, CHANGED_SERIES), 1.0);
    assert_eq!(sample(&handle, REJECTED_METRIC), 0.0);
    assert!(sample(&handle, LAST_SUCCESS_METRIC) > last_success);

    shutdown.trigger();
    running.await.expect("loop ends with the shutdown token");
    let text = logs.text();
    for once in [
        "watching secret files",
        "secrets reloaded",
        "secret reload recovered",
    ] {
        assert_eq!(text.matches(once).count(), 1, "{once}: {text}");
    }
    assert!(text.contains(API_KEY), "{text}");
    assert!(!text.contains(OLD) && !text.contains(NEW), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_configuration_without_live_secrets_says_so_once_and_keeps_running() {
    let (logs, _logs_guard) = capture();
    let directory = SecretsDir::new();
    let (_, reloader) = load(&directory);
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let loop_shutdown = shutdown.clone();
    let running = tokio::spawn(async move { reload_secrets(reloader, &loop_shutdown).await });
    wait_for_polls(3).await;
    assert!(!running.is_finished());
    shutdown.trigger();
    running.await.expect("loop ends with the shutdown token");
    assert_eq!(logs.text().matches("no secret reloads").count(), 1);
}
