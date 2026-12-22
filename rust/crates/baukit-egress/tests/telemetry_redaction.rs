#![cfg(test)]
//! Checks that errors, request debug output, and telemetry never carry URL
//! secrets or raw error bodies. Runs as its own test binary so its subscriber
//! sees every callsite.

use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::{HeaderMap, HeaderValue, header::AUTHORIZATION};
use baukit_egress::{
    AddressPolicy, EgressError, EgressOptions, EgressRequest, GuardedClient, GuardedConnector,
    HostAllowlist, StaticResolver,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tracing_subscriber::fmt::format::FmtSpan;
use url::Url;

const SECRETS: [&str; 7] = [
    "url-secret",
    "path-secret",
    "query-secret",
    "header-secret",
    "body-secret",
    "request-secret",
    "content-type-secret",
];
const SECRET_PATH: &str = "/hook/path-secret?token=query-secret";
const ERROR_BODY: &str = r#"{"error":{"code":"inventory_sequence_gap","message":"body-secret@example.com","requestId":"request-secret","details":{"email":"body-secret@example.com"}}}"#;

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl CapturedLogs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log buffer should not be poisoned"))
            .into_owned()
    }
}

impl io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .expect("log buffer should not be poisoned")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn assert_no_secret(text: &str) {
    for secret in SECRETS {
        assert!(!text.contains(secret), "{secret} leaked into: {text}");
    }
}

async fn read_request_head(stream: &mut TcpStream) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
            return;
        }
    }
}

async fn failing_server() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("local server should bind");
    let port = listener
        .local_addr()
        .expect("local server should report its address")
        .port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            read_request_head(&mut stream).await;
            let response = format!(
                "HTTP/1.1 409 Conflict\r\ncontent-length: {}\r\ncontent-type: application/content-type-secret\r\nconnection: close\r\n\r\n{ERROR_BODY}",
                ERROR_BODY.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    port
}

async fn incomplete_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        read_request_head(&mut stream).await;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nb\r\nbody-secret\r\n")
            .await
            .expect("write partial body");
        std::future::pending::<()>().await;
    });
    (port, task)
}

async fn closed_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener should bind")
        .local_addr()
        .expect("listener should report its address")
        .port()
}

fn secret_url(authority: &str) -> Url {
    Url::parse(&format!("http://{authority}{SECRET_PATH}")).expect("test URL should parse")
}

#[tokio::test]
async fn errors_and_telemetry_do_not_leak_url_secrets() {
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .finish();
    let _guard = baukit_test::capture_default(subscriber);

    assert_failed_requests_redacted().await;
    for oversized in [false, true] {
        assert_stream_failure_redacted(oversized).await;
    }
    assert_tunnels_redacted().await;
    assert_logs_redacted(&logs.text());
}

async fn assert_tunnels_redacted() {
    let resolver =
        StaticResolver::new().with_host("tunnel.test", [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_host_allowlist(HostAllowlist::parse("tunnel.test").expect("host allowlist"));
    let connector =
        GuardedConnector::with_resolver("test", resolver, options).expect("connector should build");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener should bind");
    let port = listener.local_addr().expect("address").port();

    connector
        .connect_tunnel(&secret_url(&format!("tunnel.test:{port}")))
        .await
        .expect("the tunnel opens");
    let error = connector
        .connect_tunnel(&secret_url("user:url-secret@tunnel.test"))
        .await
        .expect_err("credentials are refused");
    assert_no_secret(&format!("{error} {error:?}"));
}

async fn assert_failed_requests_redacted() {
    let resolver = StaticResolver::new().with_host("hooks.test", [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_host_allowlist(HostAllowlist::parse("hooks.test").expect("host allowlist"))
        .with_error_body_limit(1024)
        .expect("error body limit is valid");
    let client = GuardedClient::with_resolver("test", Arc::new(resolver), options)
        .expect("guarded client should build");
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Bearer header-secret"),
    );
    let urls = [
        (
            secret_url(&format!("hooks.test:{}", failing_server().await)),
            true,
        ),
        (
            secret_url(&format!("hooks.test:{}", closed_port().await)),
            false,
        ),
        (secret_url("user:url-secret@hooks.test"), false),
    ];

    for (url, returns_error_body) in urls {
        let request = EgressRequest::post(url).with_headers(headers.clone());
        assert_no_secret(&format!("{request:?}"));
        for streaming in [false, true] {
            let error = if streaming {
                client
                    .execute_stream(request.clone())
                    .await
                    .err()
                    .expect("stream request fails")
            } else {
                client
                    .execute(request.clone())
                    .await
                    .expect_err("each request should fail")
            };
            assert_no_secret(&error.to_string());
            assert_no_secret(&format!("{error:?}"));
            assert_eq!(error.error_body().is_some(), returns_error_body, "{error}");
            if let Some(body) = error.error_body() {
                assert_eq!(body.bytes(), ERROR_BODY.as_bytes());
                assert_eq!(body.problem_code(), Some("inventory_sequence_gap"));
                assert_no_secret(&format!("{body:?}"));
            }
        }
    }
}

#[tokio::test]
async fn a_response_hides_its_body_and_header_values() {
    let app = axum::Router::new().route(
        "/token",
        axum::routing::get(|| async { ([("set-cookie", "sid=header-secret")], "body-secret") }),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener should bind");
    let port = listener.local_addr().expect("address").port();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    let client = GuardedClient::new("test", options).expect("client");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/token")).expect("url");

    let response = client
        .execute(EgressRequest::get(url))
        .await
        .expect("the server answers");

    assert_eq!(response.body(), b"body-secret");
    let debug = format!("{response:?}");
    assert_no_secret(&debug);
    assert!(
        debug.contains("200") && debug.contains("set-cookie"),
        "{debug}"
    );
    server.abort();
}

async fn assert_stream_failure_redacted(oversized: bool) {
    let (port, task) = incomplete_server().await;
    let limit = if oversized { 3 } else { 100 };
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_max_response_bytes(limit)
        .expect("limit")
        .with_request_timeout(Duration::from_secs(2))
        .expect("timeout");
    let client = GuardedClient::new("test", options).expect("client");
    let mut response = client
        .execute_stream(EgressRequest::get(secret_url(&format!("127.0.0.1:{port}"))))
        .await
        .expect("headers");
    let error = if oversized {
        let error = response.chunk().await.expect_err("too large");
        assert!(matches!(error, EgressError::ResponseTooLarge { limit: 3 }));
        error
    } else {
        assert_eq!(
            response.chunk().await.expect("first chunk"),
            Some(b"body-secret".to_vec())
        );
        let error = response.chunk().await.expect_err("timeout");
        assert!(matches!(error, EgressError::Timeout));
        error
    };
    assert_no_secret(&format!("{error:?}"));
    drop(response);
    task.abort();
}

fn assert_logs_redacted(logs: &str) {
    assert!(
        logs.contains("egress.request"),
        "spans were captured: {logs}"
    );
    assert!(
        logs.contains("egress request failed"),
        "failures were logged: {logs}"
    );
    assert!(
        logs.contains("server.address=\"hooks.test\""),
        "the host is recorded: {logs}"
    );
    let tunnel_span = "egress.request{http.request.method=CONNECT server.address=\"tunnel.test\"";
    assert!(logs.contains(tunnel_span), "the tunnel is traced: {logs}");
    assert!(
        logs.contains("problem_code=\"inventory_sequence_gap\""),
        "problem code is recorded: {logs}"
    );
    for code in ["timeout", "response_too_large"] {
        assert!(
            logs.contains(&format!("error.type=\"{code}\"")),
            "stream failure was traced: {logs}"
        );
    }
    assert!(!logs.contains("requestId"), "raw JSON leaked into: {logs}");
    assert_no_secret(logs);
}
