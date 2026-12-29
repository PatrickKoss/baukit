use std::sync::Arc;

use baukit_trace::{
    SelectedTraceSink, TraceError, TraceRecord, TraceSink as _,
    database::{self, DatabaseTrace},
    tracestate_clock, tracestate_with_clock,
};
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Row as _, postgres::PgRow};

use super::{LeaseWrite, protocol};
use crate::store::validation::status_name;
use crate::{Job, JobLease, NewJob, ReleaseReason, StoreError};

const MODEL: &str = "JobLease";
const API_NODE: &str = "api";
/// The model's `None` for a NULL `locked_by`.
const NO_WORKER: &str = "none";

fn store_error(error: TraceError) -> StoreError {
    match error {
        TraceError::Database(error) => StoreError::database(error),
        other => StoreError::InvalidData(format!("trace event: {other}")),
    }
}

/// Every line in `baukit_trace_events`, ordered by `seq`; empty when no
/// traced process created the table. Write them next to the trace files
/// before `baukit models trace --collect` merges the directory.
///
/// # Errors
/// [`StoreError::Database`] when a query fails.
pub async fn database_trace_lines(pool: &PgPool) -> Result<Vec<String>, StoreError> {
    database::database_trace_lines(pool)
        .await
        .map_err(store_error)
}

/// The sink a store emits to. `None` emits nothing.
#[derive(Clone, Debug, Default)]
pub(in crate::store) struct Tracer(Option<Arc<DatabaseTrace>>);

fn claim_number(claim: u64) -> i64 {
    i64::try_from(claim).unwrap_or(i64::MAX)
}

/// `trace_seq` of the row an emitting statement returned.
#[derive(Clone, Copy, Debug)]
pub(in crate::store) struct TraceSeq(u64);

impl TraceSeq {
    pub(in crate::store) fn of(row: &PgRow) -> Result<Self, StoreError> {
        database::seq_value(row.try_get("trace_seq")?)
            .map(Self)
            .map_err(store_error)
    }
}

/// A write whose predicate matched no row changed nothing and holds no lock.
/// Its sequence value comes after the statement returned, so it is above the
/// value of every conflicting write that statement saw.
async fn unlocked_seq(conn: &mut PgConnection) -> Result<u64, StoreError> {
    database::next_seq(conn).await.map_err(store_error)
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

    fn owned(&self, record: TraceRecord) -> TraceRecord {
        record
            .state("attempt", self.attempt)
            .state("locked_by", self.locked_by.as_str())
            .state("status", self.status.as_str())
    }
}

impl Tracer {
    pub(in crate::store) const fn none() -> Self {
        Self(None)
    }

    pub(in crate::store) fn shared(sink: SelectedTraceSink) -> Self {
        Self(Some(Arc::new(DatabaseTrace::new(sink))))
    }

    pub(in crate::store) fn from_env(process: &str) -> Result<Self, StoreError> {
        let run = baukit_trace::TraceRun::new(process, 0)
            .map_err(|error| StoreError::InvalidInput(format!("trace process name: {error}")))?;
        Ok(Self::shared(SelectedTraceSink::from_env(run)))
    }

    pub(in crate::store) fn sink(&self) -> Option<&SelectedTraceSink> {
        self.0.as_deref().map(DatabaseTrace::sink)
    }

    /// Creates `baukit_trace_events` once per process when this tracer
    /// writes lines. Concurrent processes serialize on an advisory lock.
    pub(in crate::store) async fn prepare(&self, pool: &PgPool) -> Result<(), StoreError> {
        match self.0.as_deref() {
            Some(trace) => trace.prepare(pool).await.map_err(store_error),
            None => Ok(()),
        }
    }

    /// Inserts the event on `conn`, in the transaction of the change it describes.
    async fn record(
        &self,
        conn: &mut PgConnection,
        record: &TraceRecord,
        seq: u64,
    ) -> Result<(), StoreError> {
        match self.0.as_deref() {
            Some(trace) => trace.record(conn, record, seq).await.map_err(store_error),
            None => Ok(()),
        }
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
        conn: &mut PgConnection,
        job: &Job,
        seq: TraceSeq,
    ) -> Result<(), StoreError> {
        protocol::enqueue(job.attempts);
        let record = TraceRecord::new(MODEL, API_NODE, "Enqueue")
            .arg("job", job.id.to_string())
            .state("attempt", job.attempts)
            .state("status", status_name(job.status));
        self.record(conn, &record, seq.0).await
    }

    /// `TAKE_SQL` returned the claimed row. A Lamport clock in its
    /// `tracestate` is merged before the event.
    pub(in crate::store) async fn claim(
        &self,
        conn: &mut PgConnection,
        job: &Job,
        seq: TraceSeq,
        worker: &str,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        protocol::claim(job.attempts);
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
        let record = TraceRecord::new(MODEL, worker, "Claim")
            .arg("attempt", job.attempts)
            .arg("claim", claim_number(job.claims))
            .arg("job", job.id.to_string())
            .arg("worker", worker)
            .state("attempt", job.attempts)
            .state("lease_live", lease_live)
            .state("locked_by", job.locked_by.as_deref().unwrap_or(NO_WORKER))
            .state("status", status_name(job.status));
        self.record(conn, &record, seq.0).await
    }

    /// One `Sweep` per row the two expiry sweeps changed.
    pub(in crate::store) async fn sweeps(
        &self,
        conn: &mut PgConnection,
        worker: &str,
        rows: &[PgRow],
    ) -> Result<(), StoreError> {
        protocol::sweeps(rows.len());
        for row in rows {
            let state = LeaseState::of(row)?;
            let record = state
                .owned(TraceRecord::new(MODEL, worker, "Sweep").arg("job", state.job.as_str()));
            self.record(conn, &record, state.seq).await?;
        }
        Ok(())
    }

    /// `row` is what the owned-lease update returned; `None` means the
    /// predicate matched no row.
    pub(in crate::store) async fn lease_write(
        &self,
        conn: &mut PgConnection,
        write: LeaseWrite,
        lease: &JobLease,
        row: Option<&PgRow>,
    ) -> Result<(), StoreError> {
        protocol::lease_write(write, row.is_some());
        let event = match write {
            LeaseWrite::Complete => "Complete",
            LeaseWrite::Cancel => "Cancel",
            LeaseWrite::Extend => "Extend",
        };
        self.owned_write(conn, event, None, lease, row).await
    }

    /// `record_failure`; `row` is what its owned-lease update returned.
    pub(in crate::store) async fn failure(
        &self,
        conn: &mut PgConnection,
        lease: &JobLease,
        retry: bool,
        row: Option<&PgRow>,
    ) -> Result<(), StoreError> {
        protocol::failure(row.is_some(), retry);
        self.owned_write(conn, "Fail", Some(("retry", retry)), lease, row)
            .await
    }

    /// `release_on`; `row` is what its owned-lease update returned.
    pub(in crate::store) async fn release(
        &self,
        conn: &mut PgConnection,
        lease: &JobLease,
        reason: ReleaseReason,
        row: Option<&PgRow>,
    ) -> Result<(), StoreError> {
        let consumed = reason.consumes_attempt();
        protocol::release(row.is_some(), consumed);
        self.owned_write(conn, "Release", Some(("consumed", consumed)), lease, row)
            .await
    }

    async fn owned_write(
        &self,
        conn: &mut PgConnection,
        event: &str,
        choice: Option<(&str, bool)>,
        lease: &JobLease,
        row: Option<&PgRow>,
    ) -> Result<(), StoreError> {
        let Some(sink) = self.sink() else {
            return Ok(());
        };
        let worker = lease.worker_id.as_str();
        let job = lease.job_id.to_string();
        let Some(row) = row else {
            let seq = unlocked_seq(conn).await?;
            let mut record = TraceRecord::new(MODEL, worker, event)
                .arg("claim", claim_number(lease.claim))
                .arg("job", job)
                .arg("owned", false);
            if let Some((name, chosen)) = choice {
                record = record.arg(name, chosen);
            }
            sink.emit_with_seq(record.arg("worker", worker), seq).await;
            return Ok(());
        };
        let mut record = TraceRecord::new(MODEL, worker, event)
            .arg("claim", claim_number(lease.claim))
            .arg("job", job)
            .arg("owned", true)
            .arg("worker", worker);
        if let Some((name, chosen)) = choice {
            record = record.arg(name, chosen);
        }
        let state = LeaseState::of(row)?;
        self.record(conn, &state.owned(record), state.seq).await
    }

    /// One `Requeue` per failed row that went back to pending.
    pub(in crate::store) async fn requeues(
        &self,
        conn: &mut PgConnection,
        rows: &[PgRow],
    ) -> Result<(), StoreError> {
        protocol::requeues(rows.len());
        for row in rows {
            let state = LeaseState::of(row)?;
            let record = TraceRecord::new(MODEL, API_NODE, "Requeue")
                .arg("job", state.job.as_str())
                .state("attempt", state.attempt)
                .state("status", state.status.as_str());
            self.record(conn, &record, state.seq).await?;
        }
        Ok(())
    }

    /// One `RequestCancel` per row a cancellation request changed.
    pub(in crate::store) async fn cancel_requests(
        &self,
        conn: &mut PgConnection,
        rows: &[PgRow],
    ) -> Result<(), StoreError> {
        protocol::cancel_requests(rows.len());
        for row in rows {
            let state = LeaseState::of(row)?;
            let record = state
                .owned(
                    TraceRecord::new(MODEL, API_NODE, "RequestCancel")
                        .arg("job", state.job.as_str()),
                )
                .state("cancel_requested", state.cancel_requested);
            self.record(conn, &record, state.seq).await?;
        }
        Ok(())
    }
}
