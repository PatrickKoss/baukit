use std::time::Duration;

use baukit_core::clock::{Clock, SystemClock};
use baukit_credential_vault::managed::{KeyRingStore, PostgresKeyRingStore};
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob,
};
use baukit_telemetry::metrics;
use jiff::Timestamp;

use super::{
    ActivityArchive, ArchivedChains, AuditArchive, AuditArchiveError, verify::VerifiedArchives,
};
use crate::ArchiveStore;

/// The job type of the daily archive run.
pub const ARCHIVE_JOB_TYPE: &str = "audit.archive";
/// Counter of archive runs by `result` (`completed`, `incomplete`, `failed`).
pub const ARCHIVE_RUNS_METRIC: &str = "audit_archive_runs_total";
/// Gauge of the age of the oldest entry that is due for the archive, zero when none is.
pub const ARCHIVE_OLDEST_DUE_METRIC: &str = "audit_archive_oldest_due_age_seconds";
/// Gauge of chains whose archive failed the last verification.
pub const ARCHIVE_BROKEN_CHAINS_METRIC: &str = "audit_archive_broken_chains";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
const FAILED: &str = "audit_archive_failed";

pub(crate) fn describe_archive_metrics() {
    metrics::describe_counter!(ARCHIVE_RUNS_METRIC, "Audit archive runs by result");
    metrics::describe_gauge!(
        ARCHIVE_OLDEST_DUE_METRIC,
        metrics::Unit::Seconds,
        "Age of the oldest audit or activity entry that is due for the archive"
    );
    metrics::describe_gauge!(
        ARCHIVE_BROKEN_CHAINS_METRIC,
        "Audit chains whose archive failed the last verification"
    );
}

/// A recurring job that verifies the archive, moves the entries that are due and deletes what expired.
///
/// A step that fails does not keep the later ones from their work. The job then fails, and its retry finds
/// what is left.
pub struct AuditArchiveJob<O, S, K = PostgresKeyRingStore, C = SystemClock> {
    chains: AuditArchive<O>,
    feeds: Option<ActivityArchive<O, K>>,
    store: S,
    recurring: RecurringJob,
    clock: C,
}

impl<O: ArchiveStore + 'static, S: JobStore> AuditArchiveJob<O, S> {
    /// # Errors
    ///
    /// [`JobError`] when the daily interval is rejected.
    pub fn new(chains: AuditArchive<O>, store: S) -> Result<Self, JobError> {
        let interval = FixedUtcInterval::new(DAILY)
            .map_err(|_| JobError::permanent("invalid_archive_interval"))?;
        Ok(Self {
            chains,
            feeds: None,
            store,
            recurring: RecurringJob::new(ARCHIVE_JOB_TYPE, interval, MAX_ATTEMPTS),
            clock: SystemClock,
        })
    }
}

impl<O, S, K, C> AuditArchiveJob<O, S, K, C>
where
    O: ArchiveStore + 'static,
    S: JobStore,
    K: KeyRingStore + 'static,
    C: Clock,
{
    /// Archives the activity log too.
    #[must_use]
    pub fn with_activity<L: KeyRingStore + 'static>(
        self,
        feeds: ActivityArchive<O, L>,
    ) -> AuditArchiveJob<O, S, L, C> {
        AuditArchiveJob {
            chains: self.chains,
            feeds: Some(feeds),
            store: self.store,
            recurring: self.recurring,
            clock: self.clock,
        }
    }

    /// Reads the next slot from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> AuditArchiveJob<O, S, K, D> {
        AuditArchiveJob {
            chains: self.chains,
            feeds: self.feeds,
            store: self.store,
            recurring: self.recurring,
            clock,
        }
    }

    /// Register with `WorkerRunner::with_recurring`, so a slot that fails for good still
    /// schedules the next one.
    #[must_use]
    pub const fn recurring(&self) -> RecurringJob {
        self.recurring
    }

    /// Safe to call from every worker replica at startup.
    ///
    /// # Errors
    ///
    /// [`JobError::retryable`] when the store rejects the row.
    pub async fn enqueue_initial(&self, now: Timestamp) -> Result<EnqueueOutcome, JobError> {
        self.recurring
            .enqueue_initial(&self.store, now)
            .await
            .map_err(|error| JobError::retryable("enqueue_failed").log_cause(&error))
    }

    async fn run(&self, cancellation: &JobCancellation) -> Result<(), JobError> {
        let mut steps = Steps::default();
        let verified = steps.keep(self.chains.verify_chains().await);
        publish_broken(verified);
        proceed(cancellation)?;
        let archived = steps.keep(self.chains.archive_chains().await);
        if let Some(feeds) = &self.feeds {
            proceed(cancellation)?;
            steps.keep(feeds.archive_feeds().await);
        }
        proceed(cancellation)?;
        steps.keep(self.chains.remove_expired().await);
        let age = self.oldest_due_age().await;
        if let Some(age) = steps.keep(age) {
            metrics::gauge!(ARCHIVE_OLDEST_DUE_METRIC).set(age);
        }
        let result = steps.result(archived);
        metrics::counter!(ARCHIVE_RUNS_METRIC, "result" => result.as_str()).increment(1);
        steps.failed.map_or(Ok(()), Err)
    }

    async fn oldest_due_age(&self) -> Result<f64, AuditArchiveError> {
        let chains = self.chains.oldest_due_age().await?.unwrap_or_default();
        let feeds = match &self.feeds {
            Some(feeds) => feeds.oldest_due_age().await?.unwrap_or_default(),
            None => 0.0,
        };
        Ok(chains.max(feeds))
    }
}

fn proceed(cancellation: &JobCancellation) -> Result<(), JobError> {
    if cancellation.is_cancelled() {
        return Err(JobError::retryable("archive_cancelled"));
    }
    Ok(())
}

/// An unread chain leaves the gauge as it is, so it never hides a break.
fn publish_broken(verified: Option<VerifiedArchives>) {
    if let Some(verified) = verified {
        let broken = u32::try_from(verified.broken).unwrap_or(u32::MAX);
        metrics::gauge!(ARCHIVE_BROKEN_CHAINS_METRIC).set(f64::from(broken));
    }
}

/// The first failure of a run.
#[derive(Default)]
struct Steps {
    failed: Option<JobError>,
}

impl Steps {
    fn keep<T>(&mut self, step: Result<T, AuditArchiveError>) -> Option<T> {
        match step {
            Ok(done) => Some(done),
            Err(error) => {
                let failed = JobError::retryable(FAILED).log_cause(&error);
                self.failed.get_or_insert(failed);
                None
            }
        }
    }

    fn result(&self, archived: Option<ArchivedChains>) -> RunResult {
        if self.failed.is_some() {
            RunResult::Failed
        } else if archived.is_some_and(|archived| archived.held_back > 0) {
            RunResult::Incomplete
        } else {
            RunResult::Completed
        }
    }
}

#[derive(Clone, Copy)]
enum RunResult {
    Completed,
    Incomplete,
    Failed,
}

impl RunResult {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
        }
    }
}

impl<O, S, K, C> JobHandler for AuditArchiveJob<O, S, K, C>
where
    O: ArchiveStore + 'static,
    S: JobStore,
    K: KeyRingStore + 'static,
    C: Clock,
{
    fn job_types(&self) -> &'static [&'static str] {
        &[ARCHIVE_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        self.recurring
            .slot_of(job)
            .map_err(|error| JobError::permanent("invalid_archive_payload").log_cause(&error))?;
        self.run(&cancellation).await?;
        let next = self
            .recurring
            .next_job(job, self.clock.now())
            .map_err(|error| JobError::permanent("invalid_next_slot").log_cause(&error))?;
        self.store
            .enqueue(next)
            .await
            .map_err(|error| JobError::retryable("next_slot_not_enqueued").log_cause(&error))?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
