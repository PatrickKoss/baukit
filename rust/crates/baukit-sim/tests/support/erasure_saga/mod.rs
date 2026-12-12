//! Support for `tests/erasure_saga.rs`.

pub mod coverage;
pub mod ledger;
pub mod processes;
pub mod scope;

use baukit_jobs::Job;
use baukit_sim::Violation;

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

pub fn failed(call: &str, error: &dyn std::error::Error) -> Violation {
    Violation::new(format!("{call} failed: {error}"))
}

pub fn operation_id(job: &Job) -> Option<uuid::Uuid> {
    job.payload.get("operationId")?.as_str()?.parse().ok()
}
