use baukit_core::clock::{Clock as _, SystemClock};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::StoreError;

use super::{
    MAX_JOB_TYPE_LENGTH, PostgresJobStore, listener::notify_enqueued, validation::validate_text,
};

/// Largest number of ids one [`PostgresJobStore::requeue_failed`](super::PostgresJobStore::requeue_failed) call accepts.
pub const MAX_REQUEUE_BATCH_SIZE: usize = 1000;

/// Failed rows of the type among the ids. A row whose active dedupe key is
/// held by a pending or running row stays failed, and of several failed rows
/// sharing a dedupe key only the newest is requeued. The rows are chosen before
/// they are locked, so that two calls choose the same one per key, and locked in
/// the order of their ids, so that two calls cannot deadlock.
const REQUEUE_SQL: &str = "WITH candidates AS (SELECT DISTINCT ON (COALESCE(f.dedupe_key, f.id::text)) f.id FROM job_outbox AS f WHERE f.job_type = $1 AND f.id = ANY($2) AND f.status = 'failed' AND NOT EXISTS (SELECT 1 FROM job_outbox AS a WHERE a.job_type = f.job_type AND a.dedupe_key = f.dedupe_key AND a.status IN ('pending', 'running')) ORDER BY COALESCE(f.dedupe_key, f.id::text), f.updated_at DESC, f.id) UPDATE job_outbox AS job SET status = 'pending', attempts = 0, deferrals = 0, run_after = $3, locked_by = NULL, locked_until = NULL, cancel_requested_at = NULL, last_error = NULL, failure_reason = NULL, updated_at = GREATEST($3, job.created_at) WHERE job.id = ANY(ARRAY(SELECT chosen.id FROM job_outbox AS chosen WHERE chosen.id IN (SELECT id FROM candidates) AND chosen.status = 'failed' ORDER BY chosen.id FOR UPDATE)) RETURNING job.id";

pub(super) fn validate_requeue(job_type: &str, ids: &[Uuid]) -> Result<(), StoreError> {
    validate_text("job_type", job_type, MAX_JOB_TYPE_LENGTH)?;
    if ids.is_empty() || ids.len() > MAX_REQUEUE_BATCH_SIZE {
        return Err(StoreError::InvalidInput(format!(
            "requeue takes between 1 and {MAX_REQUEUE_BATCH_SIZE} job ids"
        )));
    }
    Ok(())
}

async fn requeue_failed_on(
    connection: &mut PgConnection,
    job_type: &str,
    ids: &[Uuid],
    now: Timestamp,
) -> Result<Vec<Uuid>, StoreError> {
    let requeued: Vec<Uuid> = sqlx::query_scalar(REQUEUE_SQL)
        .bind(job_type)
        .bind(ids)
        .bind(now.to_sqlx())
        .fetch_all(&mut *connection)
        .await?;
    if !requeued.is_empty() {
        notify_enqueued(connection, job_type).await?;
    }
    Ok(requeued)
}

impl PostgresJobStore {
    /// Returns failed jobs of `job_type` among `ids` to pending, ready now.
    ///
    /// Requeued rows restart with zero attempts and deferrals and no failure
    /// reason or last error. Ids of other types or statuses are ignored. A
    /// failed row whose active dedupe key a pending or running row holds stays
    /// failed, and of several failed rows sharing one key only the newest is
    /// requeued. Returns the requeued ids and notifies
    /// [`JOB_ENQUEUED_CHANNEL`](super::JOB_ENQUEUED_CHANNEL) when there is at least one.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] for an invalid `job_type` or when `ids` is
    /// empty or longer than [`MAX_REQUEUE_BATCH_SIZE`], and
    /// [`StoreError::Database`] when the transaction fails. The jobs can be pending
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
        self.answers
            .of(async |connection| requeue_failed_on(connection, job_type, ids, now).await)
            .await
    }
}
