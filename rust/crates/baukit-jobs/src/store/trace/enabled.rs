use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use baukit_trace::{
    SelectedTraceSink, TraceRecord, TraceSink as _, trace_event, tracestate_clock,
    tracestate_with_clock,
};
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Row as _, Transaction, postgres::PgRow};

use super::LeaseWrite;
use crate::store::validation::status_name;
use crate::{Job, JobLease, NewJob, StoreError};

const MODEL: &str = "JobLease";
const API_NODE: &str = "api";
/// The model's `None` for a NULL `locked_by`.
const NO_WORKER: &str = "none";
const NEXT_SEQ_SQL: &str = "SELECT nextval('baukit_trace_seq')";
const TABLE_LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('baukit-trace:events', 0))";
const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS baukit_trace_events (seq BIGINT PRIMARY KEY, process TEXT NOT NULL, line TEXT NOT NULL)";
const INSERT_SQL: &str = "INSERT INTO baukit_trace_events (seq, process, line) VALUES ($1, $2, $3)";
const TABLE_EXISTS_SQL: &str = "SELECT to_regclass('baukit_trace_events') IS NOT NULL";
const EXPORT_SQL: &str = "SELECT line FROM baukit_trace_events ORDER BY seq";

/// Every line in `baukit_trace_events`, ordered by `seq`; empty when no
/// traced process created the table. Write them next to the trace files
/// before `baukit models trace --collect` merges the directory.
///
/// # Errors
/// [`StoreError::Database`] when a query fails.
pub async fn database_trace_lines(pool: &PgPool) -> Result<Vec<String>, StoreError> {
    let exists: bool = sqlx::query_scalar(TABLE_EXISTS_SQL)
        .fetch_one(pool)
        .await
        .map_err(StoreError::database)?;
    if !exists {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(EXPORT_SQL)
        .fetch_all(pool)
        .await
        .map_err(StoreError::database)
}

#[derive(Debug)]
struct Shared {
    sink: SelectedTraceSink,
    table_ready: AtomicBool,
}

/// The sink a store emits to. `None` emits nothing.
#[derive(Clone, Debug, Default)]
pub(in crate::store) struct Tracer(Option<Arc<Shared>>);

/// `trace_seq` of the row an emitting statement returned.
#[derive(Clone, Copy, Debug)]
pub(in crate::store) struct TraceSeq(u64);

impl TraceSeq {
    pub(in crate::store) fn of(row: &PgRow) -> Result<Self, StoreError> {
        seq_value(row.try_get("trace_seq")?).map(Self)
    }
}

/// The transaction a single-statement write runs in, so its trace line
/// commits with it.
pub(in crate::store) struct TraceTx(Transaction<'static, Postgres>);

impl TraceTx {
    pub(in crate::store) fn conn(&mut self) -> &mut PgConnection {
        &mut self.0
    }

    pub(in crate::store) async fn commit(self) -> Result<(), StoreError> {
        self.0.commit().await.map_err(StoreError::database)
    }
}

fn seq_value(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value)
        .map_err(|_| StoreError::InvalidData(format!("negative trace sequence {value}")))
}

/// A write whose predicate matched no row changed nothing and holds no lock.
/// Its sequence value comes after the statement returned, so it is above the
/// value of every conflicting write that statement saw.
async fn unlocked_seq(conn: &mut PgConnection) -> Result<u64, StoreError> {
    let value: i64 = sqlx::query_scalar(NEXT_SEQ_SQL)
        .fetch_one(conn)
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
        Self(Some(Arc::new(Shared {
            sink,
            table_ready: AtomicBool::new(false),
        })))
    }

    pub(in crate::store) fn from_env(process: &str) -> Result<Self, StoreError> {
        let run = baukit_trace::TraceRun::new(process, 0)
            .map_err(|error| StoreError::InvalidInput(format!("trace process name: {error}")))?;
        Ok(Self::shared(SelectedTraceSink::from_env(run)))
    }

    pub(in crate::store) fn sink(&self) -> Option<&SelectedTraceSink> {
        self.0.as_deref().map(|shared| &shared.sink)
    }

    /// Creates `baukit_trace_events` once per process when this tracer
    /// writes lines. Concurrent processes serialize on an advisory lock.
    pub(in crate::store) async fn prepare(&self, pool: &PgPool) -> Result<(), StoreError> {
        let Some(shared) = self.0.as_deref() else {
            return Ok(());
        };
        if shared.sink.process().is_none() || shared.table_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut transaction = pool.begin().await.map_err(StoreError::database)?;
        for sql in [TABLE_LOCK_SQL, CREATE_TABLE_SQL] {
            sqlx::query(sql)
                .execute(&mut *transaction)
                .await
                .map_err(StoreError::database)?;
        }
        transaction.commit().await.map_err(StoreError::database)?;
        shared.table_ready.store(true, Ordering::Release);
        Ok(())
    }

    pub(in crate::store) async fn begin(&self, pool: &PgPool) -> Result<TraceTx, StoreError> {
        pool.begin()
            .await
            .map(TraceTx)
            .map_err(StoreError::database)
    }

    /// Inserts the event on `conn`, in the transaction of the change it describes.
    async fn record(
        &self,
        conn: &mut PgConnection,
        record: &TraceRecord,
        seq: u64,
    ) -> Result<(), StoreError> {
        let Some(sink) = self.sink() else {
            return Ok(());
        };
        let (Some(line), Some(process)) = (
            sink.encode_with_seq(record, seq)
                .map_err(|error| StoreError::InvalidData(format!("trace event: {error}")))?,
            sink.process(),
        ) else {
            return Ok(());
        };
        let seq = i64::try_from(seq)
            .map_err(|_| StoreError::InvalidData(format!("trace sequence {seq} exceeds BIGINT")))?;
        sqlx::query(INSERT_SQL)
            .bind(seq)
            .bind(process)
            .bind(line)
            .execute(conn)
            .await
            .map_err(StoreError::database)?;
        Ok(())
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
        let event = match write {
            LeaseWrite::Complete => "Complete",
            LeaseWrite::Cancel => "Cancel",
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
        self.owned_write(conn, "Fail", Some(retry), lease, row)
            .await
    }

    async fn owned_write(
        &self,
        conn: &mut PgConnection,
        event: &str,
        retry: Option<bool>,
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
            match retry {
                Some(retry) => {
                    trace_event!(sink, seq: seq, model: MODEL, node: worker, event: event,
                        args: { attempt: lease.attempt, job: job, owned: false, retry: retry, worker: worker },
                        state: {});
                }
                None => {
                    trace_event!(sink, seq: seq, model: MODEL, node: worker, event: event,
                        args: { attempt: lease.attempt, job: job, owned: false, worker: worker },
                        state: {});
                }
            }
            return Ok(());
        };
        let mut record = TraceRecord::new(MODEL, worker, event)
            .arg("attempt", lease.attempt)
            .arg("job", job)
            .arg("owned", true)
            .arg("worker", worker);
        if let Some(retry) = retry {
            record = record.arg("retry", retry);
        }
        let state = LeaseState::of(row)?;
        self.record(conn, &state.owned(record), state.seq).await
    }

    /// One `RequestCancel` per row a cancellation request changed.
    pub(in crate::store) async fn cancel_requests(
        &self,
        conn: &mut PgConnection,
        rows: &[PgRow],
    ) -> Result<(), StoreError> {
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
