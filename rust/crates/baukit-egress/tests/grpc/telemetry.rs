use std::{
    io,
    sync::{Arc, Mutex},
};

use baukit_egress::{EGRESS_REQUEST_DURATION_SECONDS, EGRESS_REQUESTS_TOTAL, HostAllowlist};
use baukit_telemetry::{
    OpenTelemetrySpanExt as _,
    opentelemetry::trace::{SpanKind, TraceContextExt as _},
    testing::TraceCapture,
};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use tonic::{Code, Request};
use tracing::Instrument as _;

use super::support::{
    ECHO, HANG, HOST, LATE_STATUS, PROXY_DOWN, QUIET, SHORT, STATUS, Server, channel, code,
    loopback, stream, unary, unary_request, url,
};

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("logs").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Every `(status, outcome, count)` series, and the number of duration samples.
fn samples(recorder: &DebuggingRecorder) -> (Vec<(String, String, u64)>, usize) {
    let mut series = Vec::new();
    let mut durations = 0;
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let key = key.key();
        let label = |name: &str| {
            let found = key.labels().find(|label| label.key() == name);
            found.map(|label| label.value().to_owned())
        };
        assert_eq!(label("destination").as_deref(), Some("ingest"));
        match value {
            DebugValue::Histogram(values) if key.name() == EGRESS_REQUEST_DURATION_SECONDS => {
                durations += values.len();
            }
            DebugValue::Counter(count) if key.name() == EGRESS_REQUESTS_TOTAL => {
                if let (Some(status), Some(outcome)) = (label("status"), label("outcome")) {
                    series.push((status, outcome, count));
                }
            }
            _ => {}
        }
    }
    series.sort();
    (series, durations)
}

#[tokio::test]
async fn every_call_counts_once_with_bounded_labels() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let server = Server::plain().await;
    let channel = server.channel(loopback().without_circuit_breaker());

    unary(&channel, ECHO, "x").await.expect("the echo");
    for (path, failure) in [
        (STATUS, Code::NotFound),
        (LATE_STATUS, Code::NotFound),
        (STATUS, Code::Unavailable),
        (STATUS, Code::ResourceExhausted),
        (STATUS, Code::Unauthenticated),
    ] {
        unary(&channel, path, code(failure))
            .await
            .expect_err("a status");
    }
    unary(&channel, PROXY_DOWN, "x").await.expect_err("503");
    let mut first_only = stream(&channel, ECHO, tokio_stream::iter([b"x".to_vec()]))
        .await
        .expect("opens");
    first_only.message().await.expect("message");
    drop(first_only);
    drop(
        stream(&channel, QUIET, tokio_stream::empty())
            .await
            .expect("opens"),
    );
    tokio::time::timeout(SHORT, unary(&channel, HANG, "x"))
        .await
        .expect_err("dropped");

    let sample =
        |status: &str, outcome: &str, count| (status.to_owned(), outcome.to_owned(), count);
    let (series, durations) = samples(&recorder);
    assert_eq!(
        series,
        [
            sample("200", "canceled", 1),
            sample("200", "permanent", 2),
            sample("200", "rate_limited", 1),
            sample("200", "revoked", 1),
            sample("200", "success", 2),
            sample("200", "unavailable", 1),
            sample("503", "unavailable", 1),
            sample("none", "canceled", 1),
        ]
    );
    assert_eq!(durations, 9, "every answered call has a duration");
}

#[tokio::test]
async fn telemetry_carries_a_listed_host_and_no_secret() {
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::CLOSE)
        .with_ansi(false)
        .finish();
    let _guard = baukit_test::capture_default(subscriber);
    let server = Server::plain().await;
    let secret = format!("{HOST}:{}/path-secret?token=query-secret", server.port);
    let mut errors = String::new();
    for address in [
        format!("http://{secret}"),
        format!("http://user:url-secret@{secret}"),
    ] {
        let options = loopback().with_host_allowlist(HostAllowlist::parse(HOST).expect("host"));
        let channel = channel(url(&address), options);
        errors.push_str(&format!("{channel:?}"));
        let mut request = Request::new(code(Code::Internal));
        let token = "Bearer header-secret".parse().expect("metadata");
        request.metadata_mut().insert("authorization", token);
        let error = unary_request(&channel, STATUS, request)
            .await
            .expect_err("a status or a refusal");
        errors.push_str(&format!("{error:?} {error}"));
    }

    let text = String::from_utf8(logs.0.lock().expect("logs").clone()).expect("utf-8");
    let span = format!("egress.request{{http.request.method=POST server.address=\"{HOST}\"");
    assert!(text.contains(&span), "{text}");
    assert!(text.contains("rpc.grpc.status_code=13"), "{text}");
    for part in ["path-secret", "query-secret", "url-secret", "header-secret"] {
        assert!(!text.contains(part), "{part} in {text}");
        assert!(!errors.contains(part), "{part} in {errors}");
    }
}

#[tokio::test]
async fn a_call_carries_the_active_trace_and_replaces_a_stale_one() {
    let capture = TraceCapture::install();
    let server = Server::plain().await;
    let channel = server.channel(loopback());
    let caller = tracing::info_span!("job");
    let trace_id = caller.context().span().span_context().trace_id();
    let mut request = Request::new(b"x".to_vec());
    let stale = "00-11111111111111111111111111111111-2222222222222222-01";
    let stale = stale.parse().expect("metadata");
    request.metadata_mut().insert("traceparent", stale);

    unary_request(&channel, ECHO, request)
        .instrument(caller)
        .await
        .expect("the echo");

    let calls = server.calls();
    let sent = calls[0]["traceparent"].to_str().expect("traceparent");
    let span = capture.span("egress.request").expect("the egress span");
    assert_eq!(
        sent,
        format!("00-{trace_id}-{}-01", span.span_context.span_id())
    );
    assert_eq!(span.span_kind, SpanKind::Client);
}
