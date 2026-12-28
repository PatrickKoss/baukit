use std::{error::Error, time::Duration};

use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob,
};
use baukit_telemetry::tracing;
use jiff::Timestamp;

use crate::{
    AuditLog, ChainVerification, RetentionPolicy,
    pass::{Pass, PassError},
};

/// The job type of the daily verify-then-retain pass.
pub const MAINTENANCE_JOB_TYPE: &str = "audit.maintenance";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
const CHAINS_UNAVAILABLE: &str = "audit_chains_unavailable";

/// The retryable error with `code`, after a log line with the cause that the code leaves out.
fn logged(cause: &(dyn Error + 'static), code: &'static str) -> JobError {
    tracing::warn!(
        message = "audit maintenance failed",
        code,
        error = error_without_values(cause)
    );
    JobError::retryable(code)
}

/// A recurring job that verifies every tenant chain, then applies retention.
///
/// Verification runs first, so retention never removes rows before a break in them is counted.
#[derive(Clone, Debug)]
pub struct AuditMaintenanceJob<L, S, C = SystemClock> {
    verification: ChainVerification<L>,
    store: S,
    policy: RetentionPolicy,
    recurring: RecurringJob,
    clock: C,
}

impl<L: AuditLog + 'static, S: JobStore> AuditMaintenanceJob<L, S> {
    /// # Errors
    ///
    /// [`JobError`] when the daily interval is rejected.
    pub fn new(log: L, store: S, policy: RetentionPolicy) -> Result<Self, JobError> {
        let interval = FixedUtcInterval::new(DAILY)
            .map_err(|_| JobError::permanent("invalid_maintenance_interval"))?;
        Ok(Self {
            verification: ChainVerification::new(log),
            store,
            policy,
            recurring: RecurringJob::new(MAINTENANCE_JOB_TYPE, interval, MAX_ATTEMPTS),
            clock: SystemClock,
        })
    }
}

impl<L: AuditLog + 'static, S: JobStore, C: Clock> AuditMaintenanceJob<L, S, C> {
    /// Reads the retention horizon and the next slot from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> AuditMaintenanceJob<L, S, D> {
        AuditMaintenanceJob {
            verification: self.verification,
            store: self.store,
            policy: self.policy,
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
            .map_err(|error| logged(&error, "enqueue_failed"))
    }

    async fn verify_and_retain(&self, cancellation: &JobCancellation) -> Result<(), JobError> {
        let now = self.clock.now();
        let mut pass = Pass::default();
        loop {
            if cancellation.is_cancelled() {
                return Err(JobError::retryable("maintenance_cancelled"));
            }
            let step = pass
                .step(&self.verification, &self.policy, now)
                .await
                .map_err(|error| match error {
                    PassError::Unread(_) => JobError::retryable(CHAINS_UNAVAILABLE),
                    PassError::Store(error) => logged(&error, CHAINS_UNAVAILABLE),
                })?;
            if !step.more {
                return Ok(());
            }
        }
    }
}

impl<L: AuditLog + 'static, S: JobStore, C: Clock> JobHandler for AuditMaintenanceJob<L, S, C> {
    fn job_types(&self) -> &'static [&'static str] {
        &[MAINTENANCE_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        self.recurring
            .slot_of(job)
            .map_err(|_| JobError::permanent("invalid_maintenance_payload"))?;
        self.verify_and_retain(&cancellation).await?;
        let next = self
            .recurring
            .next_job(job, self.clock.now())
            .map_err(|_| JobError::permanent("invalid_next_slot"))?;
        self.store
            .enqueue(next)
            .await
            .map_err(|error| logged(&error, "next_slot_not_enqueued"))?;
        Ok(())
    }
}
