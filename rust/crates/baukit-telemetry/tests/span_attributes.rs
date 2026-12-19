//! Pins the attribute sets a traced request exports: span attributes, protocol span events, and
//! the JSON log line that carries the span fields. Dashboards and queries read these names, so a
//! rename shows up as a snapshot diff.

use std::collections::BTreeMap;

use baukit_telemetry::testing::TraceCapture;
use baukit_trace::trace_event;
use opentelemetry_sdk::trace::SpanData;
use serde::Serialize;

#[derive(Serialize)]
struct ExportedEvent {
    name: String,
    attributes: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct ExportedSpan {
    name: String,
    attributes: BTreeMap<String, String>,
    events: Vec<ExportedEvent>,
}

fn attribute_map<'a>(
    attributes: impl IntoIterator<Item = &'a opentelemetry::KeyValue>,
) -> BTreeMap<String, String> {
    attributes
        .into_iter()
        .map(|pair| (pair.key.to_string(), pair.value.to_string()))
        .filter(|(key, _)| !key.starts_with("code.") && !key.starts_with("thread."))
        .collect()
}

fn exported(span: SpanData) -> ExportedSpan {
    ExportedSpan {
        name: span.name.into_owned(),
        attributes: attribute_map(&span.attributes),
        events: span
            .events
            .iter()
            .map(|event| ExportedEvent {
                name: event.name.to_string(),
                attributes: attribute_map(&event.attributes),
            })
            .collect(),
    }
}

#[test]
fn request_span_attributes_match_the_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    let capture = TraceCapture::install();
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    {
        let request = tracing::info_span!(
            target: "span_attributes",
            "request",
            request_id = "req-1",
            http.request.method = "POST",
            http.route = "/items/{id}",
            http.response.status_code = tracing::field::Empty,
        );
        let _request = request.enter();
        {
            let job = tracing::info_span!(
                target: "span_attributes",
                "job",
                job.kind = "email",
                job.attempt = 2_i64
            );
            let _job = job.enter();
            runtime.block_on(async {
                trace_event!(baukit_trace::NoopTraceSink, model: "JobLease", node: "w1",
                    event: "Claim", otel: { attempt: 2_i64 }, args: {}, state: {});
            });
            tracing::info!(target: "span_attributes", outcome = "claimed", "job claimed");
        }
        request.record("http.response.status_code", 201_i64);
    }

    let mut spans: Vec<ExportedSpan> = capture.finished_spans().into_iter().map(exported).collect();
    spans.sort_by(|left, right| left.name.cmp(&right.name));
    let log_line = capture
        .log_line("job claimed")
        .ok_or("the job log line was not written")?;

    insta::with_settings!({ prepend_module_to_snapshot => false }, {
        insta::assert_yaml_snapshot!("span_attributes__spans", spans, {
            "[].attributes.busy_ns" => "[duration]",
            "[].attributes.idle_ns" => "[duration]",
        });
        insta::assert_json_snapshot!("span_attributes__log_line", log_line, {
            ".timestamp" => "[timestamp]",
            ".trace_id" => "[trace-id]",
            ".span_id" => "[span-id]",
        });
    });
    Ok(())
}
