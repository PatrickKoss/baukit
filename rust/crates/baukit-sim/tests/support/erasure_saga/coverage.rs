//! The events the seeds reached.

use std::collections::BTreeMap;

use super::processes::Shared;

pub type Coverage = Shared<BTreeMap<Reached, u64>>;

/// The events a batch of seeds must reach. Without one of them the batch proves less than it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reached {
    CrashBeforeCommit,
    CrashAfterCommit,
    WaitedForLock,
    ErasureRejected,
    KeyReplayed,
    InlineCompleted,
    InlineTimedOut,
    WorkerCompleted,
    WorkerCrashed,
    CrashBeforeJobFailure,
    LeaseLost,
    LeaseExpired,
    AttemptsExhausted,
    Rejected,
    Requeued,
    RequeueCompleted,
    Deferred,
    UnnoticedLeaseLoss,
    CompletionOfFailedRefused,
    ReplayedOverNewRows,
    SecondErasure,
    CancelledPending,
    CancelledRunning,
    CompletedDespiteCancellation,
}

pub const MODEL_REACHES: [Reached; 15] = [
    Reached::CrashBeforeCommit,
    Reached::CrashAfterCommit,
    Reached::WaitedForLock,
    Reached::ErasureRejected,
    Reached::KeyReplayed,
    Reached::InlineCompleted,
    Reached::InlineTimedOut,
    Reached::WorkerCompleted,
    Reached::WorkerCrashed,
    Reached::LeaseLost,
    Reached::LeaseExpired,
    Reached::AttemptsExhausted,
    Reached::Rejected,
    Reached::Requeued,
    Reached::RequeueCompleted,
];

pub const BEYOND_REACHES: [Reached; 10] = [
    Reached::Requeued,
    Reached::RequeueCompleted,
    Reached::Deferred,
    Reached::UnnoticedLeaseLoss,
    Reached::CrashBeforeJobFailure,
    Reached::ReplayedOverNewRows,
    Reached::SecondErasure,
    Reached::CancelledPending,
    Reached::CancelledRunning,
    Reached::CompletedDespiteCancellation,
];

pub const JOB_ALONE_REACHES: [Reached; 2] = [Reached::Requeued, Reached::CompletionOfFailedRefused];
