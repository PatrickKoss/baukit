//! Support for `tests/erasure_saga.rs`.

pub mod coverage;
pub mod ledger;
pub mod processes;
pub mod scope;

use baukit_jobs::Job;
use baukit_sim::Violation;
use baukit_trace::TraceRecord;
use processes::SUBJECT;

const MODEL: &str = "ErasureSaga";

/// Empties a process slot.
pub fn take<T>(slots: &mut [Option<T>], slot: usize) -> Option<T> {
    slots.get_mut(slot).and_then(Option::take)
}

/// Fills a process slot.
pub fn put<T>(slots: &mut [Option<T>], slot: usize, process: T) {
    if let Some(entry) = slots.get_mut(slot) {
        *entry = Some(process);
    }
}

pub fn line(node: &str, event: &str) -> TraceRecord {
    TraceRecord::new(MODEL, node, event).arg("subject", SUBJECT)
}

pub fn failed(call: &str, error: &dyn std::error::Error) -> Violation {
    Violation::new(format!("{call} failed: {error}"))
}

pub fn operation_id(job: &Job) -> Option<uuid::Uuid> {
    job.payload.get("operationId")?.as_str()?.parse().ok()
}
