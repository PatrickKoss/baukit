use baukit_core::{
    clock::{Clock as _, SystemClock},
    savepoint::Savepoint,
};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, Row as _, postgres::PgRow};
use uuid::Uuid;

use crate::StoreError;

use super::{
    MAX_JOB_TYPE_LENGTH, PostgresJobStore, listener::notify_enqueued, trace::lease_state_columns,
    validation::validate_text,
};

/// Largest number of ids one [`PostgresJobStore::requeue_failed`](super::PostgresJobStore::requeue_failed) call accepts.
pub const MAX_REQUEUE_BATCH_SIZE: usize = 1000;

const TYPE_LOCK_NAMESPACE: &str = "baukit-jobs:requeue:";
const TYPE_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";
const ACTIVE_DEDUPE_INDEX: &str = "job_outbox_active_dedupe_idx";

/// Failed rows of the type among the ids. A row whose active dedupe key is
/// held by a pending or running row stays failed, and of several failed rows
/// sharing a dedupe key only the newest is requeued. The rows are locked in
/// the order of their ids, as every other statement does that locks several jobs.
const REQUEUE_SQL: &str = concat!(
    "WITH candidates AS (SELECT DISTINCT ON (COALESCE(f.dedupe_key, f.id::text)) f.id FROM job_outbox AS f WHERE f.job_type = $1 AND f.id = ANY($2) AND f.status = 'failed' AND NOT EXISTS (SELECT 1 FROM job_outbox AS a WHERE a.job_type = f.job_type AND a.dedupe_key = f.dedupe_key AND a.status IN ('pending', 'running')) ORDER BY COALESCE(f.dedupe_key, f.id::text), f.updated_at DESC, f.id) UPDATE job_outbox AS job SET status = 'pending', attempts = 0, deferrals = 0, run_after = $3, locked_by = NULL, locked_until = NULL, cancel_requested_at = NULL, last_error = NULL, failure_reason = NULL, updated_at = GREATEST($3, job.created_at) WHERE job.id = ANY(ARRAY(SELECT chosen.id FROM job_outbox AS chosen WHERE chosen.id IN (SELECT id FROM candidates) AND chosen.status = 'failed' ORDER BY chosen.id FOR UPDATE)) RETURNING ",
    lease_state_columns!()
);

pub(super) fn validate_requeue(job_type: &str, ids: &[Uuid]) -> Result<(), StoreError> {
    validate_text("job_type", job_type, MAX_JOB_TYPE_LENGTH)?;
    if ids.is_empty() || ids.len() > MAX_REQUEUE_BATCH_SIZE {
        return Err(StoreError::InvalidInput(format!(
            "requeue takes between 1 and {MAX_REQUEUE_BATCH_SIZE} job ids"
        )));
    }
    Ok(())
}

/// Lets one call at a time requeue jobs of a type, until its transaction ends. Two calls could
/// otherwise each requeue a job of the same key, or wait for each other's keys.
async fn lock_type(connection: &mut PgConnection, job_type: &str) -> Result<(), sqlx::Error> {
    sqlx::query(TYPE_LOCK_SQL)
        .bind(format!("{TYPE_LOCK_NAMESPACE}{job_type}"))
        .execute(connection)
        .await
        .map(drop)
}

/// Whether a job enqueued since the statement began holds the key of a chosen one. Under `READ
/// COMMITTED` the next statement sees that job and leaves the chosen one out. Under a higher
/// isolation level it keeps the old snapshot and fails again, so the repeats have a limit.
fn took_an_active_key(error: &sqlx::Error) -> bool {
    error.as_database_error().is_some_and(|error| {
        error.is_unique_violation() && error.constraint() == Some(ACTIVE_DEDUPE_INDEX)
    })
}

async fn requeue_failed_on(
    connection: &mut PgConnection,
    job_type: &str,
    ids: &[Uuid],
    now: Timestamp,
) -> Result<Vec<PgRow>, StoreError> {
    lock_type(connection, job_type).await?;
    let mut repeats = 0..ids.len();
    let requeued = loop {
        let mut savepoint = Savepoint::open(connection).await?;
        let requeued: Result<Vec<PgRow>, sqlx::Error> = sqlx::query(REQUEUE_SQL)
            .bind(job_type)
            .bind(ids)
            .bind(now.to_sqlx())
            .fetch_all(savepoint.connection())
            .await;
        match savepoint.close(requeued, |error| error).await {
            Err(error) if took_an_active_key(&error) && repeats.next().is_some() => {}
            requeued => break requeued?,
        }
    };
    if !requeued.is_empty() {
        notify_enqueued(connection, job_type).await?;
    }
    Ok(requeued)
}

impl PostgresJobStore {
    /// Returns failed jobs of `job_type` among `ids` to pending, ready now.
    ///
    /// Requeued rows restart with zero attempts and deferrals and no failure
    /// reason or last error. `claims` keeps its value, so a worker that still
    /// holds an old lease of the job cannot write it. Ids of other types or
    /// statuses are ignored. A failed row whose active dedupe key a pending or
    /// running row holds stays failed, and of several failed rows sharing one
    /// key only the newest is requeued. Returns the requeued ids and notifies
    /// [`JOB_ENQUEUED_CHANNEL`](super::JOB_ENQUEUED_CHANNEL) when there is at least one.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid `job_type` or when `ids` is
    /// empty or longer than [`MAX_REQUEUE_BATCH_SIZE`], and
    /// [`StoreError::Database`] when the transaction fails. Under an isolation level above `READ
    /// COMMITTED` that includes a dedupe key that another job takes during the call. The jobs can be pending
    /// even then, when only the answer to the `COMMIT` was lost. A repeated call
    /// leaves those out of its result.
    pub async fn requeue_failed(
        &self,
        job_type: &str,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(job_type, ids, SystemClock.now())
            .await
    }

    /// Like [`Self::requeue_failed`], with the jobs ready to run from `now`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::requeue_failed`].
    pub async fn requeue_failed_at(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        validate_requeue(job_type, ids)?;
        self.answers.prepare(&self.tracer).await?;
        self.answers
            .of(async |connection| {
                let rows = requeue_failed_on(&mut *connection, job_type, ids, now).await?;
                self.tracer.requeues(&mut *connection, &rows).await?;
                rows.iter().map(|row| Ok(row.try_get("id")?)).collect()
            })
            .await
    }
}
