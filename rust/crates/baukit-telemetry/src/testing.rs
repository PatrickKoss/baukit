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
use tracing::subscriber::DefaultGuard;
use tracing_log::{LogTracer, log::SetLoggerError};
use tracing_subscriber::{
    EnvFilter, Layer as _, Registry, filter::filter_fn, fmt::MakeWriter, fmt::format::JsonFields,
    layer::SubscriberExt as _,
};

use crate::{JsonEventFormatter, SpanFieldLayer};

/// The span event name of every protocol event, as `baukit-trace` emits it.
const PROTOCOL_EVENT_NAME: &str = "baukit.protocol";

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
        Self::with_filter_layer(None)
    }

    /// Installs the capture behind the filter a process gets from `RUST_LOG=directives`,
    /// with the same caps on library targets. Events of the `log` crate are captured too, for
    /// the rest of the process,
    /// unless the process already has a `log` logger.
    #[must_use]
    pub fn install_with_rust_log(directives: &str) -> Self {
        static LOG_EVENTS: OnceLock<Result<(), SetLoggerError>> = OnceLock::new();
        LOG_EVENTS.get_or_init(LogTracer::init);
        Self::with_filter_layer(Some(crate::resolve_filter(
            None,
            Some(directives.to_owned()),
        )))
    }

    fn with_filter_layer(filter: Option<EnvFilter>) -> Self {
        global::set_text_map_propagator(TraceContextPropagator::new());
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let logs = LogBuffer::default();
        let subscriber = Registry::default()
            .with(filter)
            .with(SpanFieldLayer)
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("baukit-test")))
            .with(
                tracing_subscriber::fmt::layer()
                    .event_format(JsonEventFormatter)
                    .fmt_fields(JsonFields::new())
                    .with_writer(logs.clone())
                    .with_filter(filter_fn(crate::protocol::is_log_event)),
            );
        let guard = crate::capture::capture_default(subscriber);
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

    /// The `baukit.protocol` events of every ended span, in the order they
    /// were emitted. Each is its attributes as `(key, value)` sorted by key,
    /// without the `level`, `target` and `code.*` metadata the tracing bridge
    /// adds, so a test sees every key the emitter chose.
    #[must_use]
    pub fn protocol_events(&self) -> Vec<Vec<(String, String)>> {
        let spans = self.finished_spans();
        let mut events: Vec<_> = spans
            .iter()
            .flat_map(|span| span.events.iter())
            .filter(|event| event.name == PROTOCOL_EVENT_NAME)
            .collect();
        events.sort_by_key(|event| event.timestamp);
        events
            .into_iter()
            .map(|event| {
                let mut attributes: Vec<(String, String)> = event
                    .attributes
                    .iter()
                    .map(|attribute| (attribute.key.to_string(), attribute.value.to_string()))
                    .filter(|(key, _)| !is_bridge_metadata(key))
                    .collect();
                attributes.sort();
                attributes
            })
            .collect()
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

fn is_bridge_metadata(key: &str) -> bool {
    key == "level" || key == "target" || key.starts_with("code.")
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
