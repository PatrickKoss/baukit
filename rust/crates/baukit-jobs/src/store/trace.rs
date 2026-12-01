//! JobLease trace events (`models/JobLease`). Each method runs after the
//! statement it describes has committed and logs only what that statement
//! returned. Without the `trace-validation` feature every method is a no-op.

use jiff::Timestamp;
use sqlx::postgres::PgRow;

use crate::{Job, JobLease, StoreError};

/// Lease columns an emitting statement returns.
macro_rules! lease_state_columns {
    () => {
        "id, status, attempts, locked_by, cancel_requested_at IS NOT NULL AS cancel_requested"
    };
}
pub(super) use lease_state_columns;

/// A terminal write by a lease holder.
#[derive(Clone, Copy, Debug)]
pub(super) enum LeaseWrite {
    Complete,
    Cancel,
}

#[cfg(feature = "trace-validation")]
pub(super) use enabled::Tracer;

#[cfg(not(feature = "trace-validation"))]
pub(super) use disabled::Tracer;

#[cfg(not(feature = "trace-validation"))]
mod disabled {
    use std::future::{Future, ready};

    use super::{Job, JobLease, LeaseWrite, PgRow, StoreError, Timestamp};

    #[derive(Clone, Debug, Default)]
    pub(in crate::store) struct Tracer;

    impl Tracer {
        pub(in crate::store) const fn none() -> Self {
            Self
        }

        pub(in crate::store) fn enqueue(&self, _job: &Job) -> impl Future<Output = ()> + Send {
            ready(())
        }

        pub(in crate::store) fn claim(
            &self,
            _job: &Job,
            _worker: &str,
            _now: Timestamp,
        ) -> impl Future<Output = ()> + Send {
            ready(())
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
            _write: LeaseWrite,
            _lease: &JobLease,
            _row: Option<&PgRow>,
        ) -> impl Future<Output = Result<(), StoreError>> + Send {
            ready(Ok(()))
        }

        pub(in crate::store) fn failure(
            &self,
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

    use baukit_trace::{SelectedTraceSink, trace_event};
    use sqlx::Row as _;

    use super::{Job, JobLease, LeaseWrite, PgRow, StoreError, Timestamp};
    use crate::store::validation::status_name;

    const MODEL: &str = "JobLease";
    const API_NODE: &str = "api";
    /// The model's `None` for a NULL `locked_by`.
    const NO_WORKER: &str = "none";

    /// The sink a store emits to. `None` emits nothing.
    #[derive(Clone, Debug, Default)]
    pub(in crate::store) struct Tracer(Option<Arc<SelectedTraceSink>>);

    struct LeaseState {
        job: String,
        status: String,
        attempt: i32,
        locked_by: String,
        cancel_requested: bool,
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
            })
        }
    }

    impl Tracer {
        pub(in crate::store) const fn none() -> Self {
            Self(None)
        }

        pub(in crate::store) fn new(sink: SelectedTraceSink) -> Self {
            Self(Some(Arc::new(sink)))
        }

        pub(in crate::store) fn sink(&self) -> Option<&SelectedTraceSink> {
            self.0.as_deref()
        }

        /// `enqueue` inserted a new row.
        pub(in crate::store) async fn enqueue(&self, job: &Job) {
            let Some(sink) = self.sink() else { return };
            trace_event!(sink, model: MODEL, node: API_NODE, event: "Enqueue",
                args: { job: job.id.to_string() },
                state: { attempt: job.attempts, status: status_name(job.status) });
        }

        /// `TAKE_SQL` returned the claimed row.
        pub(in crate::store) async fn claim(&self, job: &Job, worker: &str, now: Timestamp) {
            let Some(sink) = self.sink() else { return };
            let lease_live = job.locked_until.is_some_and(|until| until > now);
            trace_event!(sink, model: MODEL, node: worker, event: "Claim",
            args: { attempt: job.attempts, job: job.id.to_string(), worker: worker },
            state: {
                attempt: job.attempts,
                lease_live: lease_live,
                locked_by: job.locked_by.as_deref().unwrap_or(NO_WORKER),
                status: status_name(job.status),
            });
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
                trace_event!(sink, model: MODEL, node: worker, event: "Sweep",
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
                    trace_event!(sink, model: MODEL, node: worker, event: event,
                    args: { attempt: attempt, job: job, owned: true, worker: worker },
                    state: {
                        attempt: state.attempt,
                        locked_by: state.locked_by,
                        status: state.status,
                    });
                }
                None => {
                    trace_event!(sink, model: MODEL, node: worker, event: event,
                        args: { attempt: attempt, job: job, owned: false, worker: worker },
                        state: {});
                }
            }
            Ok(())
        }

        /// `record_failure`; `row` is what its owned-lease update returned.
        pub(in crate::store) async fn failure(
            &self,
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
                    trace_event!(sink, model: MODEL, node: worker, event: "Fail",
                    args: { attempt: attempt, job: job, owned: true, retry: retry, worker: worker },
                    state: {
                        attempt: state.attempt,
                        locked_by: state.locked_by,
                        status: state.status,
                    });
                }
                None => {
                    trace_event!(sink, model: MODEL, node: worker, event: "Fail",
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
                trace_event!(sink, model: MODEL, node: API_NODE, event: "RequestCancel",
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
