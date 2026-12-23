use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;

use super::PostgresJobStore;
use crate::{
    MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE, StoreError, TerminalJobCleanupOutcome, TerminalJobCutoffs,
};

/// How long [`PostgresJobStore::purges`] keeps a finished job unless the product needs another time.
pub const FINISHED_JOB_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

impl PostgresJobStore {
    /// The purge of succeeded and cancelled `job_outbox` rows for the maintenance run.
    ///
    /// Rows go `retention` after they finished, see [`FINISHED_JOB_RETENTION`]. Failed rows stay
    /// for inspection and repair, so delete them with [`Self::cleanup_terminal_jobs`] once nobody
    /// needs them. The retained kinds of this store stay too: retain a
    /// [`RecurringJob`](crate::RecurringJob) that runs less often than every `retention`, because
    /// its finished row keeps the slot from running twice.
    #[must_use]
    pub fn purges(&self, retention: SignedDuration) -> Purges {
        let store = self.clone();
        Purges::new().with("job_outbox", move |now| {
            let store = store.clone();
            async move {
                let finished_before = cutoff(now, retention);
                let cutoffs = TerminalJobCutoffs {
                    succeeded_before: finished_before,
                    cancelled_before: finished_before,
                    failed_before: Timestamp::UNIX_EPOCH,
                };
                store
                    .cleanup_terminal_jobs(cutoffs, PURGE_BATCH.get())
                    .await
                    .map(|outcome| PurgeBatch::of(outcome.total(), PURGE_BATCH))
            }
        })
    }

    /// Deletes at most one batch of terminal jobs.
    ///
    /// A row is eligible when its status is `succeeded`, `cancelled`, or
    /// `failed` and its `updated_at` is earlier than that status's cutoff.
    /// Kinds configured with [`Self::retain_kinds`] are never eligible. Kinds
    /// configured with [`Self::retain_failed_kinds`] are ineligible when failed.
    /// Pending and running jobs are never eligible, including running jobs
    /// whose lease has expired. Concurrently locked rows are skipped.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when `batch_size` is zero or above the maximum,
    /// [`StoreError::Database`] when the delete fails, and [`StoreError::InvalidData`] for an
    /// unknown returned status.
    pub async fn cleanup_terminal_jobs(
        &self,
        cutoffs: TerminalJobCutoffs,
        batch_size: u32,
    ) -> Result<TerminalJobCleanupOutcome, StoreError> {
        if batch_size == 0 || batch_size > MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE {
            return Err(StoreError::InvalidInput(format!(
                "terminal-job cleanup batch size must be between 1 and {MAX_TERMINAL_JOB_CLEANUP_BATCH_SIZE}"
            )));
        }

        let delete = sqlx::query_scalar(
            r#"WITH candidates AS (
                SELECT id FROM job_outbox
                WHERE NOT (job_type = ANY($6)) AND (
                    (status = 'succeeded' AND updated_at < $1)
                    OR (status = 'cancelled' AND updated_at < $2)
                    OR (status = 'failed' AND updated_at < $3 AND NOT (job_type = ANY($5)))
                )
                ORDER BY updated_at, id FOR UPDATE SKIP LOCKED LIMIT $4
            )
            DELETE FROM job_outbox AS job USING candidates
            WHERE job.id = candidates.id RETURNING job.status"#,
        )
        .bind(cutoffs.succeeded_before.to_sqlx())
        .bind(cutoffs.cancelled_before.to_sqlx())
        .bind(cutoffs.failed_before.to_sqlx())
        .bind(i64::from(batch_size))
        .bind(&self.retained_failed_kinds)
        .bind(&self.retained_kinds);
        let deleted_statuses: Vec<String> = self
            .answers
            .of(async |connection| Ok(delete.fetch_all(connection).await?))
            .await?;

        let mut outcome = TerminalJobCleanupOutcome::default();
        for status in deleted_statuses {
            match status.as_str() {
                "succeeded" => outcome.succeeded += 1,
                "cancelled" => outcome.cancelled += 1,
                "failed" => outcome.failed += 1,
                value => {
                    return Err(StoreError::InvalidData(format!(
                        "terminal-job cleanup returned status `{value}`"
                    )));
                }
            }
        }
        Ok(outcome)
    }
}
