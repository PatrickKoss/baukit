//! JobLease trace events (`models/JobLease`). Without the `trace-validation`
//! feature every method is a no-op and no statement touches the trace table.
//!
//! With the feature, every emitting statement also returns
//! `nextval('baukit_trace_seq')`, taken while it holds the row lock, and the
//! event's `seq` is that value. Conflicting events on one row are then
//! numbered in the order PostgreSQL serialized them, across processes.
//!
//! An event that changed a row is inserted into `baukit_trace_events` on the
//! connection that changed it, before that transaction commits: the line
//! exists exactly when the change does, even if the process dies right after
//! the commit or the caller rolls back. The trace builds create the table on
//! first use; it has no migration. A write whose predicate matched no row
//! changed nothing and goes to the process's trace file.

use crate::StoreError;

/// The column an emitting statement adds to its `RETURNING` list.
#[cfg(feature = "trace-validation")]
macro_rules! trace_seq_column {
    () => {
        ", nextval('baukit_trace_seq') AS trace_seq"
    };
}

/// Without the feature, statements take no sequence value.
#[cfg(not(feature = "trace-validation"))]
macro_rules! trace_seq_column {
    () => {
        ""
    };
}
pub(super) use trace_seq_column;

/// Lease columns an emitting statement returns.
macro_rules! lease_state_columns {
    () => {
        concat!(
            "id, status, attempts, claims, locked_by, cancel_requested_at IS NOT NULL AS cancel_requested",
            $crate::store::trace::trace_seq_column!()
        )
    };
}
pub(super) use lease_state_columns;

/// The trace output of one process, shared by all of its job stores so they
/// write one file. Attach it with [`crate::PostgresJobStore::with_trace`].
///
/// Without the `trace-validation` feature it is empty and changes nothing.
#[derive(Clone, Debug, Default)]
pub struct JobTrace(Tracer);

impl JobTrace {
    /// A trace that writes nothing.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(Tracer::none())
    }

    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, writes
    /// the events that changed no row to `<dir>/JobLease/<process>-0.ndjson`
    /// and the rest to `baukit_trace_events`. Name each process uniquely, for
    /// example `worker-<hostname>`, because processes share the directory.
    /// Otherwise the trace writes nothing.
    ///
    /// # Errors
    /// [`StoreError::InvalidInput`] when the feature is on and `process` is
    /// not ASCII letters, digits, `_` and `-`.
    pub fn from_env(process: &str) -> Result<Self, StoreError> {
        Tracer::from_env(process).map(Self)
    }

    pub(super) fn tracer(&self) -> Tracer {
        self.0.clone()
    }
}

/// A write by a lease holder.
#[derive(Clone, Copy, Debug)]
pub(super) enum LeaseWrite {
    Complete,
    Cancel,
    Extend,
}

/// The always-on half of every JobLease step: one `baukit::protocol` span
/// event on the current span. Nodes are roles, never worker or job ids.
pub(super) mod protocol {
    use baukit_trace::protocol_event;

    use super::LeaseWrite;

    const MODEL: &str = "JobLease";
    const API: &str = "api";
    const WORKER: &str = "worker";

    pub(in crate::store) fn enqueue(attempt: u32) {
        protocol_event!(MODEL, API, "Enqueue", { attempt: attempt });
    }

    pub(in crate::store) fn claim(attempt: u32) {
        protocol_event!(MODEL, WORKER, "Claim", { attempt: attempt });
    }

    pub(in crate::store) fn sweeps(count: usize) {
        if count > 0 {
            protocol_event!(MODEL, WORKER, "Sweep", { count: count });
        }
    }

    /// A renewal is an event only when it was refused: a job that runs for hours would
    /// otherwise fill its span with renewals.
    pub(in crate::store) fn lease_write(write: LeaseWrite, owned: bool) {
        let event = match write {
            LeaseWrite::Complete => "Complete",
            LeaseWrite::Cancel => "Cancel",
            LeaseWrite::Extend if owned => return,
            LeaseWrite::Extend => "Extend",
        };
        protocol_event!(MODEL, WORKER, event, { owned: owned });
    }

    pub(in crate::store) fn failure(owned: bool, retry: bool) {
        protocol_event!(MODEL, WORKER, "Fail", { owned: owned, retry: retry });
    }

    pub(in crate::store) fn release(owned: bool, consumed: bool) {
        protocol_event!(MODEL, WORKER, "Release", { owned: owned, consumed: consumed });
    }

    pub(in crate::store) fn requeues(count: usize) {
        if count > 0 {
            protocol_event!(MODEL, API, "Requeue", { count: count });
        }
    }

    pub(in crate::store) fn cancel_requests(count: usize) {
        if count > 0 {
            protocol_event!(MODEL, API, "RequestCancel", { count: count });
        }
    }
}

#[cfg(feature = "trace-validation")]
mod enabled;
#[cfg(feature = "trace-validation")]
pub use enabled::database_trace_lines;
#[cfg(feature = "trace-validation")]
pub(super) use enabled::{TraceSeq, Tracer};

#[cfg(not(feature = "trace-validation"))]
mod disabled;
#[cfg(not(feature = "trace-validation"))]
pub(super) use disabled::{TraceSeq, Tracer};
