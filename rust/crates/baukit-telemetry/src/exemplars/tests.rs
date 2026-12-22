use metrics_exporter_prometheus::PrometheusRecorder;

use crate::{
    HTTP_DURATION_BUCKETS,
    buckets::{HistogramBuckets, prometheus_builder},
    testing::TraceCapture,
};

use super::*;

const HISTOGRAM: &str = "http_request_duration_seconds";
const HISTOGRAMS: &[HistogramBuckets] = &[(HISTOGRAM, HTTP_DURATION_BUCKETS)];

fn prometheus_recorder() -> PrometheusRecorder {
    match prometheus_builder(HISTOGRAMS) {
        Ok(builder) => builder.build_recorder(),
        Err(error) => panic!("the buckets are valid: {error}"),
    }
}

fn record_request(seconds: f64) {
    metrics::histogram!(HISTOGRAM, "method" => "GET", "route" => "/items/{id}", "status" => "200")
        .record(seconds);
    metrics::counter!("http_requests_total", "method" => "GET").increment(1);
}

fn bucket_line<'a>(text: &'a str, le: &str) -> &'a str {
    let needle = format!("le=\"{le}\"}}");
    text.lines()
        .find(|line| {
            line.starts_with("http_request_duration_seconds_bucket{") && line.contains(&needle)
        })
        .unwrap_or_default()
}

#[test]
fn a_sampled_request_leaves_its_trace_id_on_the_matching_bucket() {
    let capture = TraceCapture::install();
    let recorder = prometheus_recorder();
    let handle = recorder.handle();
    let store = ExemplarStore::new(HISTOGRAMS);
    let recorder = ExemplarRecorder::new(recorder, store.clone());

    metrics::with_local_recorder(&recorder, || {
        record_request(0.004);
        let span = tracing::info_span!("http.request");
        span.in_scope(|| record_request(0.07));
    });
    let Some(span) = capture.span("http.request") else {
        panic!("the request span was exported");
    };
    let trace_id = span.span_context.trace_id().to_string();

    let text = store.render_openmetrics(&handle.render());
    assert_eq!(
        bucket_line(&text, "0.1")
            .split_once(" # ")
            .map(|(_, exemplar)| exemplar.rsplit_once(' ').map(|(head, _)| head.to_owned())),
        Some(Some(format!("{{trace_id=\"{trace_id}\"}} 0.07"))),
        "{text}"
    );
    assert!(!bucket_line(&text, "0.005").contains(" # "), "{text}");
    assert!(!bucket_line(&text, "0.25").contains(" # "), "{text}");
    assert!(text.contains("# TYPE http_requests counter\n"), "{text}");
    assert!(
        text.contains("\nhttp_requests_total{method=\"GET\"} 2\n"),
        "{text}"
    );
    assert!(text.ends_with("# EOF\n"), "{text}");
    assert!(!text.contains("\n\n"), "{text}");
}

#[test]
fn only_tracked_histograms_get_exemplars() {
    let _capture = TraceCapture::install();
    let recorder = prometheus_recorder();
    let handle = recorder.handle();
    let store = ExemplarStore::new(HISTOGRAMS);
    let recorder = ExemplarRecorder::new(recorder, store.clone());
    metrics::with_local_recorder(&recorder, || {
        tracing::info_span!("http.request").in_scope(|| {
            metrics::histogram!("other_duration_seconds").record(1.0);
            metrics::counter!("odd_counter").increment(1);
            record_request(0.07);
        });
    });
    let text = store.render_openmetrics(&handle.render());
    let exemplar_lines: Vec<&str> = text.lines().filter(|line| line.contains(" # {")).collect();
    assert_eq!(exemplar_lines.len(), 1, "{text}");
    assert!(
        exemplar_lines
            .iter()
            .all(|line| line.starts_with("http_request_duration_seconds_bucket{")),
        "{text}"
    );
    assert!(text.contains("# TYPE odd_counter unknown\n"), "{text}");
}

#[test]
fn parses_escaped_label_values() {
    let parsed = parse_sample(r#"m_bucket{route="/a\"b\\c",le="+Inf"} 1"#);
    assert_eq!(
        parsed,
        Some((
            "m_bucket",
            vec![
                ("route".to_owned(), "/a\"b\\c".to_owned()),
                ("le".to_owned(), "+Inf".to_owned()),
            ]
        ))
    );
    assert_eq!(parse_sample("m 1"), None);
    assert_eq!(parse_sample("m{} 1"), Some(("m", Vec::new())));
}

#[test]
fn help_text_quotes_are_escaped_for_openmetrics() {
    let prometheus = "# HELP jobs_total Jobs in \"done\" state, path C:\\\\tmp\n# TYPE jobs_total counter\njobs_total 1\n";
    let text = ExemplarStore::new(&[]).render_openmetrics(prometheus);
    assert!(
        text.contains("# HELP jobs Jobs in \\\"done\\\" state, path C:\\\\tmp\n"),
        "{text}"
    );
    assert!(text.contains("# TYPE jobs counter\n"), "{text}");
}

#[test]
fn a_second_registration_of_the_same_key_reuses_the_series() {
    let store = ExemplarStore::new(HISTOGRAMS);
    let key = Key::from_parts(HISTOGRAM, vec![metrics::Label::new("route", "/items")]);
    let first = store.series_for(&key);
    let second = store.series_for(&key);
    assert!(
        matches!((&first, &second), (Some(a), Some(b)) if Arc::ptr_eq(a, b)),
        "the second registration made a new series"
    );
    assert_eq!(
        store
            .series
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len(),
        1
    );
}
