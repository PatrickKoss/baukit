use std::time::Duration;

use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob,
};
use baukit_core::clock::{Clock, SystemClock};
use jiff::Timestamp;

use crate::{AuditLog, ChainVerification, RetentionPolicy, TenantId};

/// The job type of the daily verify-then-retain pass.
pub const MAINTENANCE_JOB_TYPE: &str = "audit.maintenance";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
const TENANT_PAGE: u32 = 500;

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
            .map_err(|_| JobError::permanent("invalid audit maintenance interval"))?;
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
            .map_err(|_| JobError::retryable("could not enqueue audit maintenance"))
    }

    async fn apply_retention(&self, cancellation: &JobCancellation) -> Result<(), JobError> {
        let log = self.verification.log();
        let now = self.clock.now();
        let mut after: Option<TenantId> = None;
        loop {
            let tenants = log
                .tenants(after.as_ref(), TENANT_PAGE)
                .await
                .map_err(|_| JobError::retryable("could not list audit tenants"))?;
            let Some(last) = tenants.last().cloned() else {
                return Ok(());
            };
            for tenant in &tenants {
                if cancellation.is_cancelled() {
                    return Err(JobError::retryable("audit maintenance was cancelled"));
                }
                log.apply_retention(tenant, &self.policy, now)
                    .await
                    .map_err(|_| JobError::retryable("could not apply audit retention"))?;
            }
            after = Some(last);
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
            .map_err(|_| JobError::permanent("invalid audit maintenance payload"))?;
        self.verification
            .verify_all()
            .await
            .map_err(|_| JobError::retryable("could not verify audit chains"))?;
        self.apply_retention(&cancellation).await?;
        let next = self
            .recurring
            .next_job(job, self.clock.now())
            .map_err(|_| JobError::permanent("invalid next audit maintenance slot"))?;
        self.store
            .enqueue(next)
            .await
            .map_err(|_| JobError::retryable("could not enqueue next audit maintenance"))?;
        Ok(())
    }
}
