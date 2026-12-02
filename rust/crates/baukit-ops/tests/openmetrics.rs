use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use baukit_ops::{ExemplarStore, OpsRouter};
use baukit_telemetry::{
    DeploymentEnvironment, ExemplarRecorder, HTTP_DURATION_BUCKETS, OPENMETRICS_CONTENT_TYPE,
    ProcessKind, ServiceIdentity, testing::TraceCapture,
};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder};
use tower::ServiceExt as _;

const HISTOGRAM: &str = "http_request_duration_seconds";
const BODY_LIMIT: usize = 64 * 1024;

fn identity() -> ServiceIdentity {
    ServiceIdentity::new(
        "orders",
        ProcessKind::Api,
        "1.0.0",
        "abc",
        DeploymentEnvironment::Local,
    )
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn scrape(router: Router, accept: &str) -> TestResult<(String, String)> {
    let request = Request::get("/metrics")
        .header(header::ACCEPT, accept)
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = to_bytes(response.into_body(), BODY_LIMIT).await?;
    Ok((content_type, String::from_utf8_lossy(&bytes).into_owned()))
}

#[tokio::test]
async fn an_openmetrics_scrape_finds_the_request_trace_id_on_a_duration_bucket() -> TestResult {
    let capture = TraceCapture::install();
    let builder = PrometheusBuilder::new()
        .set_buckets_for_metric(Matcher::Full(HISTOGRAM.to_owned()), HTTP_DURATION_BUCKETS)?;
    let recorder = builder.build_recorder();
    let handle = recorder.handle();
    let exemplars = ExemplarStore::new(&[(HISTOGRAM, HTTP_DURATION_BUCKETS)]);
    let recorder = ExemplarRecorder::new(recorder, exemplars.clone());
    baukit_telemetry::metrics::with_local_recorder(&recorder, || {
        tracing::info_span!("http.request").in_scope(|| {
            baukit_telemetry::metrics::histogram!(
                HISTOGRAM,
                "method" => "GET",
                "route" => "/items",
                "status" => "200"
            )
            .record(0.2);
        });
    });
    let span = capture
        .span("http.request")
        .ok_or("the request span was exported")?;
    let trace_id = span.span_context.trace_id().to_string();
    let router = OpsRouter::new(identity(), handle)
        .with_exemplars(exemplars)
        .into_router();

    let (content_type, text) = scrape(
        router.clone(),
        "application/openmetrics-text;version=1.0.0,text/plain;q=0.5",
    )
    .await?;
    assert_eq!(content_type, OPENMETRICS_CONTENT_TYPE);
    let bucket = text
        .lines()
        .find(|line| {
            line.starts_with("http_request_duration_seconds_bucket{")
                && line.contains("le=\"0.25\"")
        })
        .unwrap_or_default();
    assert!(
        bucket.contains(&format!(" # {{trace_id=\"{trace_id}\"}} 0.2 ")),
        "{text}"
    );
    assert!(text.ends_with("# EOF\n"), "{text}");

    let (content_type, text) = scrape(router, "text/plain").await?;
    assert!(content_type.starts_with("text/plain"), "{content_type}");
    assert!(!text.contains("trace_id"), "{text}");
    assert!(!text.contains("# EOF"), "{text}");
    Ok(())
}
