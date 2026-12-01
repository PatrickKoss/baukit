//! JobLease trace events (`models/JobLease`). Each method runs after the
//! statement it describes has committed and logs only what that statement
//! returned. Without the `trace-validation` feature every method is a no-op.
//!
//! With the feature, every emitting statement also returns
//! `nextval('baukit_trace_seq')`, taken while it holds the row lock, and the
//! event's `seq` is that value. Conflicting events on one row are then
//! numbered in the order PostgreSQL serialized them, across processes.

use jiff::Timestamp;
use sqlx::{PgPool, postgres::PgRow};

use crate::{Job, JobLease, NewJob, StoreError};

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
            "id, status, attempts, locked_by, cancel_requested_at IS NOT NULL AS cancel_requested",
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
    /// `<dir>/JobLease/<process>-0.ndjson`. Name each process uniquely, for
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

/// A terminal write by a lease holder.
#[derive(Clone, Copy, Debug)]
pub(super) enum LeaseWrite {
    Complete,
    Cancel,
}

#[cfg(feature = "trace-validation")]
pub(super) use enabled::{TraceSeq, Tracer};

#[cfg(not(feature = "trace-validation"))]
pub(super) use disabled::{TraceSeq, Tracer};

#[cfg(not(feature = "trace-validation"))]
mod disabled {
    use std::future::{Future, ready};

    use super::{Job, JobLease, LeaseWrite, NewJob, PgPool, PgRow, StoreError, Timestamp};

    #[derive(Clone, Debug, Default)]
    pub(in crate::store) struct Tracer;

    /// Without the feature no statement returns a sequence value.
    #[derive(Clone, Copy, Debug)]
    pub(in crate::store) struct TraceSeq;

    impl TraceSeq {
        pub(in crate::store) const fn of(_row: &PgRow) -> Result<Self, StoreError> {
            Ok(Self)
        }
    }

    impl Tracer {
        pub(in crate::store) const fn none() -> Self {
            Self
        }

        pub(in crate::store) const fn from_env(_process: &str) -> Result<Self, StoreError> {
            Ok(Self)
        }

        pub(in crate::store) fn stamp_clock(
            &self,
            job: NewJob,
        ) -> impl Future<Output = NewJob> + Send {
            ready(job)
        }

        pub(in crate::store) fn enqueue(
            &self,
            _job: &Job,
            _seq: TraceSeq,
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn claim(
            &self,
            _job: &Job,
            _seq: TraceSeq,
            _worker: &str,
            _now: Timestamp,
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn sweeps(
            &self,
            _worker: &str,
            _rows: &[PgRow],
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn lease_write(
            &self,
            _pool: &PgPool,
            _write: LeaseWrite,
            _lease: &JobLease,
            _row: Option<&PgRow>,
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn failure(
            &self,
            _pool: &PgPool,
            _lease: &JobLease,
            _retry: bool,
            _row: Option<&PgRow>,
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn cancel_requests(
            &self,
            _rows: &[PgRow],
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }
    }
}

#[cfg(feature = "trace-validation")]
mod enabled {
    use std::sync::Arc;

    use baukit_trace::{
        SelectedTraceSink, TraceRun, TraceSink as _, trace_event, tracestate_clock,
        tracestate_with_clock,
    };
    use sqlx::Row as _;

    use super::{Job, JobLease, LeaseWrite, NewJob, PgPool, PgRow, StoreError, Timestamp};
    use crate::store::validation::status_name;

    const MODEL: &str = "JobLease";
    const API_NODE: &str = "api";
    /// The model's `None` for a NULL `locked_by`.
    const NO_WORKER: &str = "none";
    const NEXT_SEQ_SQL: &str = "SELECT nextval('baukit_trace_seq')";

    /// The sink a store emits to. `None` emits nothing.
    #[derive(Clone, Debug, Default)]
    pub(in crate::store) struct Tracer(Option<Arc<SelectedTraceSink>>);

    /// `trace_seq` of the row an emitting statement returned.
    #[derive(Clone, Copy, Debug)]
    pub(in crate::store) struct TraceSeq(u64);

    impl TraceSeq {
        pub(in crate::store) fn of(row: &PgRow) -> Result<Self, StoreError> {
            seq_value(row.try_get("trace_seq")?).map(Self)
        }
    }

    fn seq_value(value: i64) -> Result<u64, StoreError> {
        u64::try_from(value)
            .map_err(|_| StoreError::InvalidData(format!("negative trace sequence {value}")))
    }

    /// A write whose predicate matched no row changed nothing and holds no
    /// lock. Its sequence value comes after the statement returned, so it is
    /// above the value of every conflicting write that statement saw.
    async fn unlocked_seq(pool: &PgPool) -> Result<u64, StoreError> {
        let value: i64 = sqlx::query_scalar(NEXT_SEQ_SQL)
            .fetch_one(pool)
            .await
            .map_err(StoreError::database)?;
        seq_value(value)
    }

    struct LeaseState {
        job: String,
        status: String,
        attempt: i32,
        locked_by: String,
        cancel_requested: bool,
        seq: u64,
    }

    impl LeaseState {
        fn of(row: &PgRow) -> Result<Self, StoreError> {
            Ok(Self {
                job: row.try_get::<uuid::Uuid, _>("id")?.to_string(),
                status: row.try_get("status")?,
                attempt: row.try_get("attempts")?,
                locked_by: row
                    .try_get::<Option<String>, _>("locked_by")?
                    .unwrap_or_else(|| NO_WORKER.to_owned()),
                cancel_requested: row.try_get("cancel_requested")?,
                seq: TraceSeq::of(row)?.0,
            })
        }
    }

    impl Tracer {
        pub(in crate::store) const fn none() -> Self {
            Self(None)
        }

        pub(in crate::store) const fn shared(sink: Arc<SelectedTraceSink>) -> Self {
            Self(Some(sink))
        }

        pub(in crate::store) fn from_env(process: &str) -> Result<Self, StoreError> {
            let run = TraceRun::new(process, 0).map_err(|error| {
                StoreError::InvalidInput(format!("trace process name: {error}"))
            })?;
            Ok(Self::shared(Arc::new(SelectedTraceSink::from_env(run))))
        }

        pub(in crate::store) fn sink(&self) -> Option<&SelectedTraceSink> {
            self.0.as_deref()
        }

        /// Carries this process's Lamport clock in the job's `tracestate`, so
        /// the worker that claims it moves its clock past the enqueue.
        pub(in crate::store) async fn stamp_clock(&self, mut job: NewJob) -> NewJob {
            let Some(sink) = self.sink() else { return job };
            let clock = sink.send_clock().await;
            let tracestate = job.trace_context.tracestate.as_deref();
            job.trace_context.tracestate = Some(tracestate_with_clock(tracestate, clock));
            job
        }

        /// `enqueue` inserted a new row.
        pub(in crate::store) async fn enqueue(
            &self,
            job: &Job,
            seq: TraceSeq,
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            trace_event!(sink, seq: seq.0, model: MODEL, node: API_NODE, event: "Enqueue",
                args: { job: job.id.to_string() },
                state: { attempt: job.attempts, status: status_name(job.status) });
            Ok(())
        }

        /// `TAKE_SQL` returned the claimed row. A Lamport clock in its
        /// `tracestate` is merged before the event.
        pub(in crate::store) async fn claim(
            &self,
            job: &Job,
            seq: TraceSeq,
            worker: &str,
            now: Timestamp,
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            let received = job
                .trace_context
                .as_ref()
                .and_then(|context| context.tracestate.as_deref())
                .and_then(tracestate_clock);
            if let Some(remote) = received {
                sink.observe_clock(remote).await;
            }
            let lease_live = job.locked_until.is_some_and(|until| until > now);
            trace_event!(sink, seq: seq.0, model: MODEL, node: worker, event: "Claim",
            args: { attempt: job.attempts, job: job.id.to_string(), worker: worker },
            state: {
                attempt: job.attempts,
                lease_live: lease_live,
                locked_by: job.locked_by.as_deref().unwrap_or(NO_WORKER),
                status: status_name(job.status),
            });
            Ok(())
        }

        /// One `Sweep` per row the two expiry sweeps changed.
        pub(in crate::store) async fn sweeps(
            &self,
            worker: &str,
            rows: &[PgRow],
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            for row in rows {
                let state = LeaseState::of(row)?;
                trace_event!(sink, seq: state.seq, model: MODEL, node: worker, event: "Sweep",
                args: { job: state.job },
                state: {
                    attempt: state.attempt,
                    locked_by: state.locked_by,
                    status: state.status,
                });
            }
            Ok(())
        }

        /// `row` is what the owned-lease update returned; `None` means the
        /// predicate matched no row.
        pub(in crate::store) async fn lease_write(
            &self,
            pool: &PgPool,
            write: LeaseWrite,
            lease: &JobLease,
            row: Option<&PgRow>,
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            let state = row.map(LeaseState::of).transpose()?;
            let worker = lease.worker_id.as_str();
            let attempt = lease.attempt;
            let job = lease.job_id.to_string();
            let event = event_name(write);
            match state {
                Some(state) => {
                    trace_event!(sink, seq: state.seq, model: MODEL, node: worker, event: event,
                    args: { attempt: attempt, job: job, owned: true, worker: worker },
                    state: {
                        attempt: state.attempt,
                        locked_by: state.locked_by,
                        status: state.status,
                    });
                }
                None => {
                    let seq = unlocked_seq(pool).await?;
                    trace_event!(sink, seq: seq, model: MODEL, node: worker, event: event,
                        args: { attempt: attempt, job: job, owned: false, worker: worker },
                        state: {});
                }
            }
            Ok(())
        }

        /// `record_failure`; `row` is what its owned-lease update returned.
        pub(in crate::store) async fn failure(
            &self,
            pool: &PgPool,
            lease: &JobLease,
            retry: bool,
            row: Option<&PgRow>,
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            let state = row.map(LeaseState::of).transpose()?;
            let worker = lease.worker_id.as_str();
            let attempt = lease.attempt;
            let job = lease.job_id.to_string();
            match state {
                Some(state) => {
                    trace_event!(sink, seq: state.seq, model: MODEL, node: worker, event: "Fail",
                    args: { attempt: attempt, job: job, owned: true, retry: retry, worker: worker },
                    state: {
                        attempt: state.attempt,
                        locked_by: state.locked_by,
                        status: state.status,
                    });
                }
                None => {
                    let seq = unlocked_seq(pool).await?;
                    trace_event!(sink, seq: seq, model: MODEL, node: worker, event: "Fail",
                        args: { attempt: attempt, job: job, owned: false, retry: retry, worker: worker },
                        state: {});
                }
            }
            Ok(())
        }

        /// One `RequestCancel` per row a cancellation request changed.
        pub(in crate::store) async fn cancel_requests(
            &self,
            rows: &[PgRow],
        ) -> Result<(), StoreError> {
            let Some(sink) = self.sink() else {
                return Ok(());
            };
            for row in rows {
                let state = LeaseState::of(row)?;
                trace_event!(sink, seq: state.seq, model: MODEL, node: API_NODE, event: "RequestCancel",
                args: { job: state.job },
                state: {
                    attempt: state.attempt,
                    cancel_requested: state.cancel_requested,
                    locked_by: state.locked_by,
                    status: state.status,
                });
            }
            Ok(())
        }
    }

    const fn event_name(write: LeaseWrite) -> &'static str {
        match write {
            LeaseWrite::Complete => "Complete",
            LeaseWrite::Cancel => "Cancel",
        }
    }
}
