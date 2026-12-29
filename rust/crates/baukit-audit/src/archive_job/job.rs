use std::time::Duration;

use baukit_core::clock::{Clock, SystemClock};
use baukit_credential_vault::managed::{KeyRingStore, PostgresKeyRingStore};
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob,
};
use baukit_telemetry::metrics;
use jiff::Timestamp;

use super::{ActivityArchive, AuditArchive, AuditArchiveError, VerifiedArchives};
use crate::ArchiveStore;

/// The job type of the daily archive run.
pub const ARCHIVE_JOB_TYPE: &str = "audit.archive";
/// Counter of archive runs by `result` (`completed`, `incomplete`, `failed`).
pub const ARCHIVE_RUNS_METRIC: &str = "audit_archive_runs_total";
/// Gauge of the age of the oldest entry that is due for the archive, zero when none is.
pub const ARCHIVE_OLDEST_DUE_METRIC: &str = "audit_archive_oldest_due_age_seconds";
/// Gauge of the Unix time at which a worker last set [`ARCHIVE_OLDEST_DUE_METRIC`]. Of several workers the
/// newest one is right.
pub const ARCHIVE_OLDEST_DUE_UPDATED_METRIC: &str =
    "audit_archive_oldest_due_updated_timestamp_seconds";
/// Gauge of chains whose archive failed its last verification.
pub const ARCHIVE_BROKEN_CHAINS_METRIC: &str = "audit_archive_broken_chains";
/// Gauge of the Unix time at which a worker last set [`ARCHIVE_BROKEN_CHAINS_METRIC`]. Of several workers the
/// newest one is right.
pub const ARCHIVE_LAST_VERIFIED_METRIC: &str = "audit_archive_last_verified_timestamp_seconds";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
const FAILED: &str = "audit_archive_failed";
const UNFINISHED: &str = "audit_archive_unfinished";
/// A slot with more work than one attempt can do goes on after this time.
const CONTINUE_AFTER: Duration = Duration::from_secs(1);
/// How often a slot goes on. The rest waits for the next slot. A worker counts an attempt for each deferral
/// above its own limit, which is 100 by default.
const MAX_CONTINUATIONS: u32 = 48;

pub(crate) fn describe_archive_metrics() {
    metrics::describe_counter!(ARCHIVE_RUNS_METRIC, "Audit archive runs by result");
    metrics::describe_gauge!(
        ARCHIVE_OLDEST_DUE_METRIC,
        metrics::Unit::Seconds,
        "Age of the oldest audit or activity entry that is due for the archive"
    );
    metrics::describe_gauge!(
        ARCHIVE_BROKEN_CHAINS_METRIC,
        "Audit chains whose archive failed its last verification"
    );
    metrics::describe_gauge!(
        ARCHIVE_OLDEST_DUE_UPDATED_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which this worker last measured the age of the oldest due entry"
    );
    metrics::describe_gauge!(
        ARCHIVE_LAST_VERIFIED_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which this worker last counted the broken archives"
    );
}

/// A recurring job that verifies the archive, moves the entries that are due and deletes what expired.
///
/// A step that fails does not keep the later ones from their work. The job then fails, and its retry finds
/// what is left. A run whose time was over defers the job, which goes on a second later, up to 48 times in a
/// slot. A slot verifies each chain once.
pub struct AuditArchiveJob<O, S, K = PostgresKeyRingStore, C = SystemClock> {
    chains: AuditArchive<O, C>,
    feeds: Option<ActivityArchive<O, K, C>>,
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
    C: Clock + Clone,
{
    /// Archives the activity log too.
    #[must_use]
    pub fn with_activity<L: KeyRingStore + 'static>(
        self,
        feeds: ActivityArchive<O, L>,
    ) -> AuditArchiveJob<O, S, L, C> {
        AuditArchiveJob {
            chains: self.chains,
            feeds: Some(feeds.with_clock(self.clock.clone())),
            store: self.store,
            recurring: self.recurring,
            clock: self.clock,
        }
    }

    /// Reads the next slot from `clock`, and times the runs with it.
    #[must_use]
    pub fn with_clock<D: Clock + Clone>(self, clock: D) -> AuditArchiveJob<O, S, K, D> {
        AuditArchiveJob {
            chains: self.chains.with_clock(clock.clone()),
            feeds: self.feeds.map(|feeds| feeds.with_clock(clock.clone())),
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

    /// Fails with a deferral when work is left and the slot may go on.
    async fn run(
        &self,
        slot: Timestamp,
        deferrals: u32,
        cancellation: &JobCancellation,
    ) -> Result<(), JobError> {
        let mut steps = Steps::default();
        if let Some(verified) = steps.keep(self.chains.verify_chains_since(slot).await) {
            self.publish_broken(verified);
            steps.left_out(verified.out_of_reach);
            steps.unfinished |= verified.unfinished;
        }
        proceed(cancellation)?;
        if let Some(chains) = steps.keep(self.chains.archive_chains().await) {
            steps.left_out(chains.held_back);
            steps.unfinished |= chains.unfinished;
        }
        if let Some(feeds) = &self.feeds {
            proceed(cancellation)?;
            if let Some(feeds) = steps.keep(feeds.archive_feeds().await) {
                steps.left_out(feeds.held_back);
                steps.unfinished |= feeds.unfinished;
            }
        }
        proceed(cancellation)?;
        if let Some(removed) = steps.keep(self.chains.remove_expired().await) {
            steps.left_out(removed.out_of_reach.saturating_add(removed.refused));
            steps.unfinished |= removed.unfinished;
        }
        let age = self.oldest_due_age().await;
        if let Some(age) = steps.keep(age) {
            metrics::gauge!(ARCHIVE_OLDEST_DUE_METRIC).set(age);
            metrics::gauge!(ARCHIVE_OLDEST_DUE_UPDATED_METRIC).set(self.unix_time());
        }
        steps.end(deferrals < MAX_CONTINUATIONS)
    }

    async fn oldest_due_age(&self) -> Result<f64, AuditArchiveError> {
        let chains = self.chains.oldest_due_age().await?.unwrap_or_default();
        let feeds = match &self.feeds {
            Some(feeds) => feeds.oldest_due_age().await?.unwrap_or_default(),
            None => 0.0,
        };
        Ok(chains.max(feeds))
    }

    /// The caller has it only when no chain failed to be read, so an unread chain never hides a break. Neither
    /// does one that no run has checked yet.
    fn publish_broken(&self, verified: VerifiedArchives) {
        if verified.broken == 0 && verified.unchecked > 0 {
            return;
        }
        let broken = u32::try_from(verified.broken).unwrap_or(u32::MAX);
        metrics::gauge!(ARCHIVE_BROKEN_CHAINS_METRIC).set(f64::from(broken));
        metrics::gauge!(ARCHIVE_LAST_VERIFIED_METRIC).set(self.unix_time());
    }

    fn unix_time(&self) -> f64 {
        self.clock.now().as_duration().as_secs_f64()
    }
}

fn proceed(cancellation: &JobCancellation) -> Result<(), JobError> {
    if cancellation.is_cancelled() {
        return Err(JobError::retryable("archive_cancelled"));
    }
    Ok(())
}

/// What the steps of a run left for a later one.
#[derive(Default)]
struct Steps {
    /// The first failure.
    failed: Option<JobError>,
    incomplete: bool,
    unfinished: bool,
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

    const fn left_out(&mut self, number: u64) {
        self.incomplete |= number > 0;
    }

    /// Counts the run, unless all it left is work for the next one.
    fn end(self, may_continue: bool) -> Result<(), JobError> {
        let continues = self.unfinished && may_continue;
        let result = match (&self.failed, self.incomplete) {
            (Some(_), _) => Some(RunResult::Failed),
            (None, true) => Some(RunResult::Incomplete),
            (None, false) if continues => None,
            (None, false) if self.unfinished => Some(RunResult::Incomplete),
            (None, false) => Some(RunResult::Completed),
        };
        if let Some(result) = result {
            metrics::counter!(ARCHIVE_RUNS_METRIC, "result" => result.as_str()).increment(1);
        }
        match self.failed {
            Some(failed) => Err(failed),
            None if continues => Err(JobError::deferred(UNFINISHED, CONTINUE_AFTER)),
            None => Ok(()),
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
    C: Clock + Clone,
{
    fn job_types(&self) -> &'static [&'static str] {
        &[ARCHIVE_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let slot = self
            .recurring
            .slot_of(job)
            .map_err(|error| JobError::permanent("invalid_archive_payload").log_cause(&error))?;
        self.run(slot.starts_at(), job.deferrals, &cancellation)
            .await?;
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
