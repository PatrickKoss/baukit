#![cfg(feature = "log-level")]

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use baukit_http::{HttpOptions, layers};
use baukit_ops::{ExemplarStore, OpsRouter};
use baukit_telemetry::{
    DeploymentEnvironment, ExemplarRecorder, HTTP_DURATION_BUCKETS, ProcessKind, ServiceIdentity,
    testing::TraceCapture,
};
use baukit_test::StartContainer as _;
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder};
use serde_json::Value;
use testcontainers::{
    GenericImage, ImageExt as _,
    core::{IntoContainerPort as _, WaitFor},
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};
use tower::ServiceExt as _;

// Same image and digest as prometheusSpec.image in deploy/platform/observability-stack.
const PROMETHEUS_IMAGE: &str = "quay.io/prometheus/prometheus";
const PROMETHEUS_TAG: &str =
    "v3.16.0-distroless@sha256:9764044e09eb2c9e1abdb12d0f0188d4efb7384b0262d3c080f0fc59045c89ba";
const PROMETHEUS_PORT: u16 = 9090;
const DOCUMENTATION_ADDRESS: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9);
const HISTOGRAM: &str = "http_request_duration_seconds";
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const POLL_ATTEMPTS: u32 = 60;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn identity() -> ServiceIdentity {
    ServiceIdentity::new(
        "orders",
        ProcessKind::Api,
        "1.0.0",
        "abc",
        DeploymentEnvironment::Local,
    )
}

/// The address of this host on its default route. Containers reach it with a rootful and with a
/// rootless daemon, whose `host-gateway` is a bridge inside the network namespace of the daemon:
/// <https://docs.docker.com/engine/security/rootless/>.
fn host_address() -> TestResult<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(DOCUMENTATION_ADDRESS)?;
    Ok(socket.local_addr()?.ip())
}

fn scrape_config(target: SocketAddr) -> String {
    format!(
        "global:\n  scrape_interval: 1s\n  scrape_timeout: 1s\nscrape_configs:\n  - job_name: ops\n    static_configs:\n      - targets: ['{target}']\n"
    )
}

async fn http_get(address: SocketAddr, path: &str) -> TestResult<Value> {
    let mut stream = TcpStream::connect(address).await?;
    let request = format!("GET {path} HTTP/1.0\r\nHost: prometheus\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    let (_, body) = response
        .split_once("\r\n\r\n")
        .ok_or("the Prometheus response has a body")?;
    Ok(serde_json::from_str(body)?)
}

async fn query(prometheus: SocketAddr, expression: &str) -> TestResult<Vec<Value>> {
    let reply = http_get(prometheus, &format!("/api/v1/query?query={expression}")).await?;
    Ok(reply
        .pointer("/data/result")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

async fn exemplar_trace_ids(prometheus: SocketAddr) -> TestResult<Vec<String>> {
    let end = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 60;
    let reply = http_get(
        prometheus,
        &format!("/api/v1/query_exemplars?query={HISTOGRAM}_bucket&start=0&end={end}"),
    )
    .await?;
    Ok(reply
        .pointer("/data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|series| {
            series
                .pointer("/exemplars")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|exemplar| {
            exemplar
                .pointer("/labels/trace_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

async fn first_value(prometheus: SocketAddr, expression: &str) -> TestResult<Option<String>> {
    Ok(query(prometheus, expression)
        .await?
        .first()
        .and_then(|sample| {
            sample
                .pointer("/value/1")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }))
}

async fn wait_for_scrape(prometheus: SocketAddr) -> TestResult<Vec<String>> {
    for _ in 0..POLL_ATTEMPTS {
        let up = first_value(prometheus, "up").await.ok().flatten();
        let trace_ids = exemplar_trace_ids(prometheus).await.unwrap_or_default();
        if up.as_deref() == Some("1") && !trace_ids.is_empty() {
            return Ok(trace_ids);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    Err("Prometheus never scraped the ops router with exemplars".into())
}

async fn serve_one_traced_request() -> TestResult {
    let app = layers(
        Router::new().route("/items", get(|| async { "ok" })),
        HttpOptions::default(),
    );
    let request = Request::get("/items")
        .header("traceparent", format!("00-{TRACE_ID}-00f067aa0ba902b7-01"))
        .body(Body::empty())?;
    let response = app.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn prometheus_parses_the_openmetrics_scrape_and_keeps_the_trace_exemplar() -> TestResult {
    let _capture = TraceCapture::install();
    let recorder = PrometheusBuilder::new()
        .set_buckets_for_metric(Matcher::Full(HISTOGRAM.to_owned()), HTTP_DURATION_BUCKETS)?
        .build_recorder();
    let handle = recorder.handle();
    let exemplars = ExemplarStore::new(&[(HISTOGRAM, HTTP_DURATION_BUCKETS)]);
    baukit_telemetry::metrics::set_global_recorder(ExemplarRecorder::new(
        recorder,
        exemplars.clone(),
    ))?;
    serve_one_traced_request().await?;

    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    let target = SocketAddr::new(host_address()?, listener.local_addr()?.port());
    let ops = OpsRouter::new(identity(), handle)
        .with_exemplars(exemplars)
        .into_router();
    let server = tokio::spawn(async move { axum::serve(listener, ops).await });

    let container = GenericImage::new(PROMETHEUS_IMAGE, PROMETHEUS_TAG)
        .with_exposed_port(PROMETHEUS_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stderr(
            "Server is ready to receive web requests.",
        ))
        .with_copy_to(
            "/etc/prometheus/prometheus.yml",
            scrape_config(target).into_bytes(),
        )
        .with_cmd([
            "--config.file=/etc/prometheus/prometheus.yml",
            "--storage.tsdb.path=/prometheus",
            "--enable-feature=exemplar-storage",
        ])
        .with_labels(baukit_test::container_labels())
        .start_container()
        .await?;
    let prometheus = SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        container.get_host_port_ipv4(PROMETHEUS_PORT).await?,
    ));

    let trace_ids = wait_for_scrape(prometheus).await?;
    assert!(trace_ids.iter().any(|id| id == TRACE_ID), "{trace_ids:?}");
    for series in [
        "http_requests_total",
        "http_request_duration_seconds_bucket",
        "http_request_duration_seconds_sum",
        "http_request_duration_seconds_count",
    ] {
        assert!(!query(prometheus, series).await?.is_empty(), "{series}");
    }
    server.abort();
    Ok(())
}
