use std::time::Duration;

use baukit_core::clock::{Clock, SystemClock};
use baukit_credential_vault::managed::{KeyRingStore, PostgresKeyRingStore};
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob,
};
use baukit_telemetry::{metrics, tracing};
use jiff::Timestamp;

use super::{ActivityArchive, AuditArchive, AuditArchiveError, VerifiedArchives, partial::Partial};
use crate::ArchiveStore;

/// The job type of the daily archive run.
pub const ARCHIVE_JOB_TYPE: &str = "audit.archive";
/// Counter of archive runs by `result` (`completed`, `incomplete`, `waiting`, `failed`).
pub const ARCHIVE_RUNS_METRIC: &str = "audit_archive_runs_total";
/// Gauge of the age of the oldest entry that is due for the archive, zero when none is.
pub const ARCHIVE_OLDEST_DUE_METRIC: &str = "audit_archive_oldest_due_age_seconds";
/// Gauge of the Unix time at which a worker last set [`ARCHIVE_OLDEST_DUE_METRIC`]. Of several workers the
/// newest one is right.
pub const ARCHIVE_OLDEST_DUE_UPDATED_METRIC: &str =
    "audit_archive_oldest_due_updated_timestamp_seconds";
/// Gauge of chains, and of segments of the activity log, whose archive failed its last verification.
pub const ARCHIVE_BROKEN_CHAINS_METRIC: &str = "audit_archive_broken_chains";
/// Gauge of the Unix time at which a worker last set [`ARCHIVE_BROKEN_CHAINS_METRIC`]. Of several workers the
/// newest one is right.
pub const ARCHIVE_LAST_VERIFIED_METRIC: &str = "audit_archive_last_verified_timestamp_seconds";

/// Gauge of the longest time that an object stayed in a store after it could have been deleted, zero when none
/// waits.
pub const ARCHIVE_OLDEST_HELD_METRIC: &str = "audit_archive_oldest_held_age_seconds";
/// Gauge of the Unix time at which a worker last set [`ARCHIVE_OLDEST_HELD_METRIC`]. Of several workers the
/// newest one is right.
pub const ARCHIVE_OLDEST_HELD_UPDATED_METRIC: &str =
    "audit_archive_oldest_held_updated_timestamp_seconds";
/// Gauge of the Unix time at which a worker last stopped because a store does not belong to its database.
pub const ARCHIVE_REFUSED_METRIC: &str = "audit_archive_refused_timestamp_seconds";
/// Gauge of the Unix time at which a worker last claimed its stores. When [`ARCHIVE_REFUSED_METRIC`] is newer,
/// the archive stands still.
pub const ARCHIVE_CLAIMED_METRIC: &str = "audit_archive_claimed_timestamp_seconds";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
const FAILED: &str = "audit_archive_failed";
const REFUSED: &str = "audit_archive_refused";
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
        "Audit chains and activity segments whose archive failed its last verification"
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
    metrics::describe_gauge!(
        ARCHIVE_OLDEST_HELD_METRIC,
        metrics::Unit::Seconds,
        "Longest time that an archived object stayed after it could have been deleted"
    );
    metrics::describe_gauge!(
        ARCHIVE_OLDEST_HELD_UPDATED_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which this worker last measured how long an expired object stayed"
    );
    metrics::describe_gauge!(
        ARCHIVE_REFUSED_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which this worker last stopped because a store belongs to another database"
    );
    metrics::describe_gauge!(
        ARCHIVE_CLAIMED_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which this worker last claimed its archive stores"
    );
}

/// A recurring job that verifies the archive, moves the entries that are due and deletes what expired.
///
/// A step that fails does not keep the later ones from their work. The job then fails, and its retry finds
/// what is left. A run whose time was over defers the job, which goes on a second later, up to 48 times in a
/// slot. A slot verifies each chain once. Each attempt begins with the next step, so a step that never ends in
/// time does not keep the others from theirs.
///
/// The job stops before it writes or deletes when a store does not belong to its database, and only verifies.
/// It does the same for 36 hours after the database moved or was restored, but that is no failure.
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
        attempts: u32,
        deferrals: u32,
        cancellation: &JobCancellation,
    ) -> Result<(), JobError> {
        let mut state = RunState::default();
        for step in Step::order(attempts.saturating_sub(1).saturating_add(deferrals)) {
            proceed(cancellation)?;
            self.take(step, slot, &mut state).await;
        }
        if let Some(age) = state.keep(self.oldest_due_age().await) {
            metrics::gauge!(ARCHIVE_OLDEST_DUE_METRIC).set(age);
            metrics::gauge!(ARCHIVE_OLDEST_DUE_UPDATED_METRIC).set(self.unix_time());
        }
        if let Some(age) = state.keep(self.chains.oldest_held_age().await) {
            metrics::gauge!(ARCHIVE_OLDEST_HELD_METRIC).set(age);
            metrics::gauge!(ARCHIVE_OLDEST_HELD_UPDATED_METRIC).set(self.unix_time());
        }
        state.end(deferrals < MAX_CONTINUATIONS)
    }

    async fn take(&self, step: Step, slot: Timestamp, state: &mut RunState) {
        if step != Step::Verify && state.stopped.is_some() {
            return;
        }
        match step {
            Step::Verify => {
                let verified = self.chains.verify_chains_since(slot).await;
                if let Some(verified) = state.keep_part(verified) {
                    self.publish_broken(verified);
                    state.left_out(verified.out_of_reach);
                    state.unfinished |= verified.unfinished;
                }
            }
            Step::Chains => {
                let chains = self.chains.archive_chains_partly().await;
                self.publish_claim(&chains);
                if let Some(chains) = state.keep_part(chains) {
                    state.left_out(chains.held_back.saturating_add(chains.in_future));
                    state.unfinished |= chains.unfinished;
                }
            }
            Step::Feeds => {
                let Some(feeds) = &self.feeds else { return };
                let feeds = feeds.archive_feeds().await;
                self.publish_claim(&feeds);
                if let Some(feeds) = state.keep(feeds) {
                    state.left_out(feeds.held_back);
                    state.unfinished |= feeds.unfinished;
                }
            }
            Step::Cleanup => {
                let removed = self.chains.remove_expired().await;
                self.publish_claim(&removed);
                if let Some(removed) = state.keep(removed) {
                    state.left_out(removed.out_of_reach);
                    state.left_out(removed.refused);
                    state.left_out(removed.unknown_consents);
                    state.unfinished |= removed.unfinished;
                }
            }
        }
    }

    /// A step that ends well has claimed the stores.
    fn publish_claim<T>(&self, step: &Result<T, AuditArchiveError>) {
        match step {
            Ok(_) => metrics::gauge!(ARCHIVE_CLAIMED_METRIC).set(self.unix_time()),
            Err(error) if error.is_refusal() => {
                metrics::gauge!(ARCHIVE_REFUSED_METRIC).set(self.unix_time());
            }
            Err(_) => {}
        }
    }

    async fn oldest_due_age(&self) -> Result<f64, AuditArchiveError> {
        let chains = self.chains.oldest_due_age().await?.unwrap_or_default();
        let feeds = match &self.feeds {
            Some(feeds) => feeds.oldest_due_age().await?.unwrap_or_default(),
            None => 0.0,
        };
        Ok(chains.max(feeds))
    }

    /// A chain that could not be read counts by its last result, so it hides no break. Without a break the gauge
    /// waits until every chain has a result.
    fn publish_broken(&self, verified: VerifiedArchives) {
        if (verified.broken, verified.broken_activity) == (0, 0) && verified.unchecked > 0 {
            return;
        }
        let broken = verified.broken.saturating_add(verified.broken_activity);
        let broken = u32::try_from(broken).unwrap_or(u32::MAX);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Verify,
    Chains,
    Feeds,
    Cleanup,
}

impl Step {
    /// The steps of the attempt after `earlier` ones, which begins one step later than the last.
    fn order(earlier: u32) -> [Self; 4] {
        let mut steps = [Self::Verify, Self::Chains, Self::Feeds, Self::Cleanup];
        for _ in 0..earlier % 4 {
            steps.rotate_left(1);
        }
        steps
    }
}

/// Why the steps that write and delete do not run.
enum Stopped {
    /// A person has to look at the stores.
    Refused(JobError),
    Waiting,
}

/// What the steps of a run left for a later one.
#[derive(Default)]
struct RunState {
    /// The first failure.
    failed: Option<JobError>,
    stopped: Option<Stopped>,
    incomplete: bool,
    unfinished: bool,
}

impl RunState {
    fn keep_part<T>(&mut self, step: Result<Partial<T>, AuditArchiveError>) -> Option<T> {
        let Partial { done, error } = self.keep(step)?;
        if let Some(error) = error {
            self.fail(&error);
        }
        Some(done)
    }

    fn keep<T>(&mut self, step: Result<T, AuditArchiveError>) -> Option<T> {
        step.map_err(|error| self.fail(&error)).ok()
    }

    fn fail(&mut self, error: &AuditArchiveError) {
        if error.is_refusal() {
            let refused = JobError::permanent(REFUSED).log_cause(error);
            self.stopped = Some(Stopped::Refused(refused));
        } else if let AuditArchiveError::Waiting { until } = error {
            tracing::warn!(
                message = "the archive waits because the database moved or was restored",
                %until
            );
            self.stopped = Some(Stopped::Waiting);
        } else {
            let failed = JobError::retryable(FAILED).log_cause(error);
            self.failed.get_or_insert(failed);
        }
    }

    const fn left_out(&mut self, number: u64) {
        self.incomplete |= number > 0;
    }

    /// Counts the run, unless all it left is work for the next one.
    fn end(self, may_continue: bool) -> Result<(), JobError> {
        let continues = self.unfinished && may_continue;
        let waits = matches!(self.stopped, Some(Stopped::Waiting));
        let failed = match self.stopped {
            Some(Stopped::Refused(refused)) => Some(refused),
            Some(Stopped::Waiting) | None => self.failed,
        };
        let result = if failed.is_some() {
            Some(RunResult::Failed)
        } else if continues && !self.incomplete {
            None
        } else if self.incomplete || self.unfinished {
            Some(RunResult::Incomplete)
        } else if waits {
            Some(RunResult::Waiting)
        } else {
            Some(RunResult::Completed)
        };
        if let Some(result) = result {
            metrics::counter!(ARCHIVE_RUNS_METRIC, "result" => result.as_str()).increment(1);
        }
        match failed {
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
    /// Nothing was written or deleted, because the database moved.
    Waiting,
    Failed,
}

impl RunResult {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Waiting => "waiting",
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
        self.run(slot.starts_at(), job.attempts, job.deferrals, &cancellation)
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
