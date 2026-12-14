use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::Router;
use tokio::net::TcpListener;

use super::*;

#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    pub(crate) fn text(&self) -> String {
        let bytes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn capture() -> (Captured, tracing::subscriber::DefaultGuard) {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    (captured, baukit_test::capture_default(subscriber))
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct ProductConfig {
    port: u16,
    #[serde(skip_serializing)]
    database_password: baukit_config::Secret<String>,
}

impl Default for ProductConfig {
    fn default() -> Self {
        Self {
            port: 0,
            database_password: baukit_config::Secret::new(String::new()),
        }
    }
}

impl baukit_config::Validate for ProductConfig {
    fn validate(&self) -> Result<(), baukit_config::ValidationErrors> {
        Ok(())
    }
}

/// Loads from secret files, because a test cannot set variables of its own process.
fn startup_log(files: &[(&str, &str)]) -> String {
    let directory = tempfile::tempdir().expect("secrets directory");
    for (name, value) in files {
        std::fs::write(directory.path().join(name), value).expect("write secret file");
    }
    let config: BaukitConfig<ProductConfig> =
        baukit_config::ConfigLoader::new("orders", DeploymentEnvironment::Local)
            .expect("loader")
            .without_local_file()
            .without_dotenv()
            .secrets_dir(directory.path())
            .load()
            .expect("configuration");
    let (captured, _guard) = capture();
    let service = ServiceInfo::new(
        "orders",
        ProcessKind::Api,
        BuildInfo::new("1.2.3", "abc1234", RUST_VERSION),
        DeploymentEnvironment::Local,
    );
    service.log_startup(&config);
    captured.text()
}

#[test]
fn startup_line_carries_the_config_with_secrets_redacted() {
    let text = startup_log(&[
        ("ORDERS__PORT", "8080"),
        ("ORDERS__DATABASE_PASSWORD", "hunter2-test-only"),
    ]);
    assert!(text.contains("service starting"), "{text}");
    assert!(text.contains("orders-api"), "{text}");
    assert!(text.contains("port: 8080"), "{text}");
    assert!(!text.contains("hunter2-test-only"), "{text}");
    assert!(!text.contains("WARN"), "{text}");
}

#[test]
fn one_startup_warning_names_the_keys_nothing_reads_without_their_values() {
    let text = startup_log(&[
        ("ORDERS__PROT", "hunter2-test-only"),
        ("ORDERS__OPS__TOKEN", "hunter2-test-only"),
    ]);
    let warnings: Vec<&str> = text.lines().filter(|line| line.contains("WARN")).collect();
    assert_eq!(warnings.len(), 1, "{text}");
    assert!(
        warnings[0].contains("ORDERS__OPS__TOKEN, ORDERS__PROT"),
        "{text}"
    );
    assert!(!text.contains("hunter2-test-only"), "{text}");
}

#[tokio::test]
async fn listener_pair_logs_addresses_and_drain_start_and_end() {
    let (captured, _guard) = capture();
    let api = TcpListener::bind("127.0.0.1:0").await.expect("bind api");
    let api_address = api.local_addr().expect("api address");
    let ops = TcpListener::bind("127.0.0.1:0").await.expect("bind ops");
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let trigger = shutdown.clone();
    let serving = serve_listener_pair(api, Router::new(), ops, Router::new(), shutdown);
    let stop = async {
        tokio::task::yield_now().await;
        trigger.trigger();
    };
    let (result, ()) = tokio::join!(serving, stop);
    result.expect("listener pair drains");
    let text = captured.text();
    assert!(text.contains("listener started"), "{text}");
    assert!(text.contains(&api_address.to_string()), "{text}");
    assert!(
        text.contains("listener=\"operations\"") || text.contains("listener=operations"),
        "{text}"
    );
    assert!(text.contains("listener drain started"), "{text}");
    assert!(text.contains("listener drain finished"), "{text}");
    assert!(text.contains("drained"), "{text}");
}
