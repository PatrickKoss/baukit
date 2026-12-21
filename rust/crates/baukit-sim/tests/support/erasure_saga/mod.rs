//! Support for `tests/erasure_saga.rs`.

pub mod coverage;
pub mod ledger;
pub mod processes;
pub mod scope;

use baukit_jobs::{FailureDisposition, Job, JobLease, JobStore as _, MemoryJobStore};
use baukit_sim::Violation;
use jiff::Timestamp;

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

/// Ends the job of a refused write the way the job runner does: a cancellation request is a reason
/// for the refusal, a lost lease is the other one.
pub async fn cancel_if_refused(
    jobs: &MemoryJobStore,
    lease: &JobLease,
    written: Option<FailureDisposition>,
    now: Timestamp,
) -> Result<(), Violation> {
    if written.is_some() {
        return Ok(());
    }
    let requested = jobs
        .cancellation_requested(lease.job_id)
        .await
        .map_err(|error| failed("cancellation_requested", &error))?;
    if requested {
        jobs.cancel(lease, now)
            .await
            .map_err(|error| failed("cancel", &error))?;
    }
    Ok(())
}

pub fn operation_id(job: &Job) -> Option<uuid::Uuid> {
    job.payload.get("operationId")?.as_str()?.parse().ok()
}
