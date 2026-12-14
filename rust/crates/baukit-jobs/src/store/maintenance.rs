use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp};

use super::PostgresJobStore;
use crate::TerminalJobCutoffs;

const FINISHED_JOB_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

impl PostgresJobStore {
    /// The purge of succeeded and cancelled `job_outbox` rows for the maintenance run.
    ///
    /// Rows go 30 days after they finished. Failed rows stay for inspection and repair, so delete
    /// them with [`Self::cleanup_terminal_jobs`] once nobody needs them. The retained kinds of this
    /// store stay too: retain a [`RecurringJob`](crate::RecurringJob) that runs less often than
    /// every 30 days, because its finished row keeps the slot from running twice.
    #[must_use]
    pub fn purges(&self) -> Purges {
        let store = self.clone();
        Purges::new().with("job_outbox", move |now| {
            let store = store.clone();
            async move {
                let finished_before = cutoff(now, FINISHED_JOB_RETENTION);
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
}
