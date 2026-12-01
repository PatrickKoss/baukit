//! In-memory span and log capture for tests, behind the `test-support` feature.
//!
//! [`TraceCapture::install`] sets the W3C propagator, an in-memory span exporter,
//! and the JSON log format of deployed services as the thread's default
//! subscriber. Use it with a current-thread Tokio runtime so spawned tasks see it.

use std::{
    io,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use opentelemetry::{global, trace::TracerProvider as _};
use opentelemetry_sdk::{
    propagation::TraceContextPropagator,
    trace::{InMemorySpanExporter, SdkTracerProvider, SpanData},
};
use serde_json::Value;
use tracing::{
    Dispatch,
    subscriber::{DefaultGuard, NoSubscriber},
};
use tracing_subscriber::{
    Registry, fmt::MakeWriter, fmt::format::JsonFields, layer::SubscriberExt as _,
};

use crate::{JsonEventFormatter, SpanFieldLayer};

/// Captured spans and JSON log lines for one test.
pub struct TraceCapture {
    exporter: InMemorySpanExporter,
    provider: SdkTracerProvider,
    logs: LogBuffer,
    _guard: DefaultGuard,
}

impl TraceCapture {
    /// Installs the capture as this thread's default subscriber.
    #[must_use]
    pub fn install() -> Self {
        global::set_text_map_propagator(TraceContextPropagator::new());
        keep_interest_per_dispatcher();
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let logs = LogBuffer::default();
        let subscriber = Registry::default()
            .with(SpanFieldLayer)
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("baukit-test")))
            .with(
                tracing_subscriber::fmt::layer()
                    .event_format(JsonEventFormatter)
                    .fmt_fields(JsonFields::new())
                    .with_writer(logs.clone()),
            );
        let guard = tracing::subscriber::set_default(subscriber);
        Self {
            exporter,
            provider,
            logs,
            _guard: guard,
        }
    }

    /// Every span that has ended so far.
    #[must_use]
    pub fn finished_spans(&self) -> Vec<SpanData> {
        // A flush failure leaves the spans already exported, which is what the caller sees.
        let _flushed = self.provider.force_flush();
        self.exporter.get_finished_spans().unwrap_or_default()
    }

    /// The first ended span with `name`.
    #[must_use]
    pub fn span(&self, name: &str) -> Option<SpanData> {
        self.finished_spans()
            .into_iter()
            .find(|span| span.name == name)
    }

    /// Every JSON log line written so far.
    #[must_use]
    pub fn log_lines(&self) -> Vec<Value> {
        self.logs
            .text()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The first log line whose `message` equals `message`.
    #[must_use]
    pub fn log_line(&self, message: &str) -> Option<Value> {
        self.log_lines()
            .into_iter()
            .find(|line| line.get("message").and_then(Value::as_str) == Some(message))
    }
}

/// With a single registered dispatcher, tracing-core computes a callsite's interest from the
/// default of whichever thread registers it first, so a test thread without a subscriber caches
/// `never` for the capture's callsites. A second, permanently registered dispatcher makes it ask
/// every live dispatcher instead.
fn keep_interest_per_dispatcher() {
    static SECOND_DISPATCHER: OnceLock<Dispatch> = OnceLock::new();
    SECOND_DISPATCHER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'writer> MakeWriter<'writer> for LogBuffer {
    type Writer = Self;

    fn make_writer(&'writer self) -> Self::Writer {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use crate::propagation::TraceContext;

    use super::*;

    #[test]
    fn captures_spans_links_and_request_ids_on_log_lines() {
        let capture = TraceCapture::install();
        let origin = TraceContext {
            traceparent: Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_owned()),
            ..TraceContext::default()
        };
        let span = tracing::info_span!(parent: None, "job", request_id = "req-9");
        assert!(origin.link(&span));
        span.in_scope(|| tracing::info!("inside"));
        drop(span);

        let Some(job) = capture.span("job") else {
            panic!("the job span was exported");
        };
        let linked: Vec<String> = job
            .links
            .iter()
            .map(|link| link.span_context.trace_id().to_string())
            .collect();
        assert_eq!(linked, ["4bf92f3577b34da6a3ce929d0e0e4736"]);
        let Some(line) = capture.log_line("inside") else {
            panic!("the log line was captured");
        };
        assert_eq!(line["request_id"], "req-9");
        assert_eq!(line["trace_id"], job.span_context.trace_id().to_string());
    }
}
