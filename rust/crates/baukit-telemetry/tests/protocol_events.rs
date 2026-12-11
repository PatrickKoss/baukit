//! A `trace_event!` inside a span becomes one span event and no log line.

use baukit_telemetry::{PROTOCOL_TARGET, testing::TraceCapture};
use baukit_trace::trace_event;

#[test]
fn protocol_events_reach_the_span_and_not_the_logs() {
    let capture = TraceCapture::install();
    {
        let span = tracing::info_span!("job");
        let _entered = span.enter();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a current-thread runtime");
        runtime.block_on(async {
            trace_event!(baukit_trace::NoopTraceSink, model: "JobLease", node: "w1", event: "Claim",
                otel: { attempt: 1_i64 },
                args: {},
                state: {});
        });
        tracing::info!("ordinary log line");
    }

    let span = capture.span("job").expect("the job span ended");
    assert_eq!(span.events.len(), 2, "{:?}", span.events);
    assert!(
        span.events
            .iter()
            .any(|event| event.name == "baukit.protocol")
    );

    let lines = capture.log_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|line| !line.to_string().contains(PROTOCOL_TARGET)),
        "{lines:?}"
    );
}
