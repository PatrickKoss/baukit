//! Trace events for TLA+ trace validation.
//!
//! Tests write one NDJSON line per protocol step in the trace event schema v1
//! (`fixtures/trace/schema-v1.json`); TLC then checks the file against a model.
//! Without the `trace-validation` feature `trace_event!` writes no file: it
//! emits a `tracing` event that carries only the model, node, event and the
//! call's `otel` fields, so production builds export protocol steps as span
//! events. The sinks stay test-only.

pub mod assert;
mod clock;
#[cfg(feature = "postgres")]
pub mod database;
mod encode;
mod error;
mod failure;
mod macros;
pub mod protocol;
mod record;
mod sink;
mod tracestate;
mod value;

pub use assert::{
    ASSERT_OUTPUT_ENV, ASSERTION_FAILURES_METRIC, AssertionFailure, AssertionId, AssertionKind,
    take_failures,
};
pub use clock::{LamportClock, SeqCounter};
pub use encode::encode_line;
pub use error::{TextFault, TraceError};
pub use failure::log_failure;
pub use record::TraceRecord;
pub use sink::{
    NdjsonFileSink, NoopTraceSink, SelectedTraceSink, TRACE_DIR_ENV, TraceRun, TraceSink,
    report_lost_events,
};
pub use tracestate::{
    TRACESTATE_KEY, clock_of as tracestate_clock, with_clock as tracestate_with_clock,
};
pub use value::{TraceMap, TraceValue};
