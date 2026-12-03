//! Trace events for TLA+ trace validation.
//!
//! Tests write one NDJSON line per protocol step in the trace event schema v1
//! (`fixtures/trace/schema-v1.json`); TLC then checks the file against a model.
//! Production builds never depend on this crate: consumers take it as an
//! optional dependency behind their own `trace-validation` feature.

mod clock;
#[cfg(feature = "postgres")]
pub mod database;
mod encode;
mod error;
mod macros;
mod record;
mod sink;
mod tracestate;
mod value;

pub use clock::{LamportClock, SeqCounter};
pub use encode::encode_line;
pub use error::TraceError;
pub use record::TraceRecord;
pub use sink::{
    NdjsonFileSink, NoopTraceSink, SelectedTraceSink, TRACE_DIR_ENV, TraceRun, TraceSink,
};
pub use tracestate::{
    TRACESTATE_KEY, clock_of as tracestate_clock, with_clock as tracestate_with_clock,
};
pub use value::{TraceMap, TraceValue};
