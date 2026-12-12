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

#[derive(Debug)]
struct ProductConfig {
    port: u16,
    database_password: baukit_config::Secret<String>,
}

#[test]
fn startup_line_carries_the_config_with_secrets_redacted() {
    let (captured, _guard) = capture();
    let service = ServiceInfo::new(
        "orders",
        ProcessKind::Api,
        BuildInfo::new("1.2.3", "abc1234", RUST_VERSION),
        DeploymentEnvironment::Local,
    );
    let config = ProductConfig {
        port: 8080,
        database_password: baukit_config::Secret::new("hunter2-test-only".to_owned()),
    };
    service.log_startup(&config);
    assert_eq!(config.port, 8080);
    assert_eq!(config.database_password.expose(), "hunter2-test-only");
    let text = captured.text();
    assert!(text.contains("service starting"), "{text}");
    assert!(text.contains("orders-api"), "{text}");
    assert!(text.contains("port: 8080"), "{text}");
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
