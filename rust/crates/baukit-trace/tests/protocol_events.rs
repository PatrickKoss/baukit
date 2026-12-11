//! `trace_event!` exports one OpenTelemetry span event per call, with only the
//! model, node, event and `otel` fields, and none on an unsampled span.

use baukit_trace::{protocol::PROTOCOL_EVENT_NAME, trace_event};
use opentelemetry::{Key, KeyValue, Value, trace::TracerProvider as _};
use opentelemetry_sdk::trace::{InMemorySpanExporter, Sampler, SdkTracerProvider, SpanData};
use tracing_subscriber::{Registry, layer::SubscriberExt};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn export_one_span(sampler: Sampler, steps: impl AsyncFnOnce()) -> TestResult<Vec<SpanData>> {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(sampler)
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = Registry::default()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("protocol-test")));
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    tracing::subscriber::with_default(subscriber, || {
        let span = tracing::info_span!("job");
        let _entered = span.enter();
        runtime.block_on(steps());
    });
    provider.force_flush()?;
    Ok(exporter.get_finished_spans()?)
}

fn attribute(attributes: &[KeyValue], key: &str) -> Option<Value> {
    attributes
        .iter()
        .find(|kv| kv.key == Key::from(key.to_owned()))
        .map(|kv| kv.value.clone())
}

#[test]
fn each_call_adds_one_span_event_with_the_allowlisted_attributes_only() -> TestResult<()> {
    let spans = export_one_span(Sampler::AlwaysOn, async || {
        trace_event!(baukit_trace::NoopTraceSink, model: "JobLease", node: "w1", event: "Claim",
            otel: { attempt: 2_i64, outcome: "claimed" },
            args: { job: "job-secret" },
            state: { session: "session-secret" });
        trace_event!(baukit_trace::NoopTraceSink, seq: 7_u64, model: "JobLease", node: "w1", event: "Complete",
            vc: { "w1" => 3 },
            args: { worker: "worker-secret" },
            state: {});
    })?;

    let [span] = spans.as_slice() else {
        panic!("expected one span, got {}", spans.len());
    };
    let events: Vec<_> = span.events.iter().collect();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.name == PROTOCOL_EVENT_NAME));

    let claim = &events[0].attributes;
    assert_eq!(attribute(claim, "protocol.model"), Some("JobLease".into()));
    assert_eq!(attribute(claim, "protocol.node"), Some("w1".into()));
    assert_eq!(attribute(claim, "protocol.event"), Some("Claim".into()));
    assert_eq!(attribute(claim, "protocol.attempt"), Some(2_i64.into()));
    assert_eq!(attribute(claim, "protocol.outcome"), Some("claimed".into()));
    let complete = &events[1].attributes;
    assert_eq!(
        attribute(complete, "protocol.event"),
        Some("Complete".into())
    );

    let keys = |attributes: &[KeyValue]| {
        let mut keys: Vec<String> = attributes.iter().map(|kv| kv.key.to_string()).collect();
        keys.sort();
        keys
    };
    let metadata = [
        "code.file.path",
        "code.line.number",
        "code.module.name",
        "level",
        "target",
    ];
    let expected = |extra: &[&str]| {
        let mut keys: Vec<String> = ["protocol.model", "protocol.node", "protocol.event"]
            .iter()
            .chain(extra)
            .chain(&metadata)
            .map(|key| (*key).to_owned())
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(claim),
        expected(&["protocol.attempt", "protocol.outcome"])
    );
    assert_eq!(keys(complete), expected(&[]));
    assert_eq!(attribute(claim, "target"), Some("baukit::protocol".into()));
    Ok(())
}

#[test]
fn an_unsampled_span_exports_no_event() -> TestResult<()> {
    let spans = export_one_span(Sampler::AlwaysOff, async || {
        trace_event!(baukit_trace::NoopTraceSink, model: "JobLease", node: "w1", event: "Claim",
            otel: { attempt: 1_i64 },
            args: {},
            state: {});
    })?;
    assert!(spans.is_empty());
    Ok(())
}

#[test]
fn protocol_event_adds_the_same_span_event_without_a_sink() -> TestResult<()> {
    let spans = export_one_span(Sampler::AlwaysOn, async || {
        baukit_trace::protocol_event!("JobLease", "worker", "Sweep", { count: 2_i64 });
    })?;
    let [span] = spans.as_slice() else {
        panic!("expected one span, got {}", spans.len());
    };
    let [event] = span.events.iter().collect::<Vec<_>>()[..] else {
        panic!("expected one event, got {}", span.events.len());
    };
    assert_eq!(event.name, PROTOCOL_EVENT_NAME);
    assert_eq!(
        attribute(&event.attributes, "protocol.event"),
        Some("Sweep".into())
    );
    assert_eq!(
        attribute(&event.attributes, "protocol.count"),
        Some(2_i64.into())
    );
    Ok(())
}
