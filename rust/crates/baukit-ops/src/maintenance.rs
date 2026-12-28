//! Runs the purges of a product: one entry point for a worker job and for a CronJob binary.
//!
//! ```no_run
//! use baukit_core::{clock::SystemClock, maintenance::Purges};
//! use baukit_ops::maintenance::Maintenance;
//!
//! async fn purge(pool: sqlx::PgPool, purges: Purges) -> bool {
//!     let report = Maintenance::new(pool, purges)
//!         .run(&SystemClock, || false)
//!         .await;
//!     for table in report.tables() {
//!         println!("{table}");
//!     }
//!     report.is_complete() && report.findings() == 0
//! }
//! ```

use std::{fmt, future::Future, sync::Arc, time::Duration};

use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
    maintenance::{DynPurge, PurgeBatch, PurgeError, Purges},
};
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FixedUtcInterval, JobCancellation, JobError, JobHandler, JobStore,
    RecurringJob, StoreError,
};
use baukit_runtime::answer_limit::answered;
use baukit_telemetry::{MetricLabel, metrics, tracing};
use jiff::Timestamp;
use sqlx::PgPool;

mod postgres;

/// Counter of rows the maintenance run deleted, by `table`.
pub const DELETED_ROWS_METRIC: &str = "maintenance_deleted_rows_total";
/// Counter of purges by `table` and `outcome` (`success`, `failed`, `absent`, `cancelled`).
pub const PURGES_METRIC: &str = "maintenance_purges_total";
/// The job type of the daily maintenance run.
pub const MAINTENANCE_JOB_TYPE: &str = "retention.purge";

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ATTEMPTS: u32 = 5;
/// How long one batch may take. It is longer than the default timeout of a job, so it matters in a
/// CronJob, where it leaves time for the other tables. An audit batch verifies a whole chain.
const BATCH_LIMIT: Duration = Duration::from_mins(15);

/// Registers the descriptions of the maintenance metrics.
pub fn describe_metrics() {
    metrics::describe_counter!(
        DELETED_ROWS_METRIC,
        "Rows deleted by the maintenance run by table"
    );
    metrics::describe_counter!(
        PURGES_METRIC,
        "Purges of the maintenance run by table and outcome"
    );
}

/// Tells whether the database has a table.
///
/// A crate may bring a purge for a table whose migration the product has not copied yet. The run
/// reports such a table as absent instead of failing on it.
pub trait Tables: Send + Sync + 'static {
    /// Returns whether `table` exists.
    fn has_table(&self, table: &str) -> impl Future<Output = Result<bool, PurgeError>> + Send;
}

/// How the purge of one table ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PurgeOutcome {
    /// Every expired row is gone.
    Success,
    /// A batch failed. Batches before it stay committed.
    Failed,
    /// The database has no such table.
    Absent,
    /// The run was cancelled before this purge finished.
    Cancelled,
}

impl PurgeOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Absent => "absent",
            Self::Cancelled => "cancelled",
        }
    }
}

/// The result of one purge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PurgedTable {
    /// The purged table.
    pub table: &'static str,
    /// Rows deleted across every batch.
    pub deleted: u64,
    /// Problems found in the table that no purge repairs, such as broken audit chains.
    pub findings: u64,
    /// How the purge ended.
    pub outcome: PurgeOutcome,
}

impl fmt::Display for PurgedTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: {}, {} rows deleted",
            self.table,
            self.outcome.as_str(),
            self.deleted
        )?;
        if self.findings > 0 {
            write!(formatter, ", {} findings", self.findings)?;
        }
        Ok(())
    }
}

/// The results of one maintenance run, in the order of its [`Purges`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MaintenanceReport(Vec<PurgedTable>);

impl MaintenanceReport {
    /// The result of each purge.
    #[must_use]
    pub fn tables(&self) -> &[PurgedTable] {
        &self.0
    }

    /// Whether no purge failed or was cancelled.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.0
            .iter()
            .all(|purged| matches!(purged.outcome, PurgeOutcome::Success | PurgeOutcome::Absent))
    }

    /// Problems found in every table together. A complete run can have some.
    ///
    /// [`MaintenanceJob`] succeeds with findings, because a retry finds the same ones and the
    /// purge reports them in a metric. A binary that nothing scrapes should exit with an error.
    #[must_use]
    pub fn findings(&self) -> u64 {
        self.0
            .iter()
            .fold(0, |total, purged| total.saturating_add(purged.findings))
    }
}

/// Runs every purge of a product, one table after the other.
#[derive(Clone, Debug)]
pub struct Maintenance<T = PgPool> {
    tables: T,
    purges: Arc<Purges>,
}

impl<T: Tables> Maintenance<T> {
    /// Runs `purges` on the database behind `tables`, usually the product's pool.
    #[must_use]
    pub fn new(tables: T, purges: Purges) -> Self {
        Self {
            tables,
            purges: Arc::new(purges),
        }
    }

    /// Runs every purge until it finds no more rows, and records both metrics per table.
    ///
    /// A failed purge is logged and the run goes on with the next table. A batch that takes longer
    /// than 15 minutes fails its purge, for example on a dead connection. `is_cancelled` is asked
    /// before every batch. Running it again, or in two replicas at once, is safe.
    pub async fn run(
        &self,
        clock: &impl Clock,
        is_cancelled: impl Fn() -> bool + Send + Sync,
    ) -> MaintenanceReport {
        let now = clock.now();
        let mut report = Vec::new();
        for purge in self.purges.as_slice() {
            let purged = self.drain(&**purge, now, &is_cancelled).await;
            let table = MetricLabel::fixed(purged.table);
            metrics::counter!(PURGES_METRIC, "table" => table.as_label(), "outcome" => purged.outcome.as_str())
                .increment(1);
            metrics::counter!(DELETED_ROWS_METRIC, "table" => table.as_label())
                .increment(purged.deleted);
            report.push(purged);
        }
        MaintenanceReport(report)
    }

    async fn drain(
        &self,
        purge: &(impl DynPurge + ?Sized),
        now: Timestamp,
        is_cancelled: &(impl Fn() -> bool + Send + Sync),
    ) -> PurgedTable {
        let table = purge.table();
        let mut total = PurgeBatch::default();
        let outcome = match self.batches(purge, now, is_cancelled, &mut total).await {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::error!(message = "purge failed", table, error = %error_without_values(&*error));
                PurgeOutcome::Failed
            }
        };
        PurgedTable {
            table,
            deleted: total.deleted,
            findings: total.findings,
            outcome,
        }
    }

    async fn batches(
        &self,
        purge: &(impl DynPurge + ?Sized),
        now: Timestamp,
        is_cancelled: &(impl Fn() -> bool + Send + Sync),
        total: &mut PurgeBatch,
    ) -> Result<PurgeOutcome, PurgeError> {
        if is_cancelled() {
            return Ok(PurgeOutcome::Cancelled);
        }
        if !self.tables.has_table(purge.table()).await? {
            return Ok(PurgeOutcome::Absent);
        }
        loop {
            if is_cancelled() {
                return Ok(PurgeOutcome::Cancelled);
            }
            let batch = answered(BATCH_LIMIT, purge.batch(now)).await?;
            total.deleted = total.deleted.saturating_add(batch.deleted);
            total.findings = total.findings.saturating_add(batch.findings);
            if !batch.more {
                return Ok(PurgeOutcome::Success);
            }
        }
    }
}

/// The daily job that runs [`Maintenance`] in a worker.
///
/// A run with a failed purge is retried. After the last attempt the runner schedules the next day,
/// because [`Self::recurring`] is registered with `WorkerRunner::with_recurring`.
#[derive(Clone, Debug)]
pub struct MaintenanceJob<S, T = PgPool, C = SystemClock> {
    maintenance: Maintenance<T>,
    store: S,
    recurring: RecurringJob,
    clock: C,
}

impl<S: JobStore, T: Tables> MaintenanceJob<S, T> {
    /// # Errors
    ///
    /// [`JobError`] when the daily interval is rejected.
    pub fn new(maintenance: Maintenance<T>, store: S) -> Result<Self, JobError> {
        let interval = FixedUtcInterval::new(DAILY)
            .map_err(|_| JobError::permanent("invalid_maintenance_interval"))?;
        Ok(Self {
            maintenance,
            store,
            recurring: RecurringJob::new(MAINTENANCE_JOB_TYPE, interval, MAX_ATTEMPTS),
            clock: SystemClock,
        })
    }
}

impl<S: JobStore, T: Tables, C: Clock> MaintenanceJob<S, T, C> {
    /// Reads the retention cutoffs and the next slot from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> MaintenanceJob<S, T, D> {
        MaintenanceJob {
            maintenance: self.maintenance,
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
    /// The errors of [`RecurringJob::enqueue_initial`].
    pub async fn enqueue_initial(&self, now: Timestamp) -> Result<EnqueueOutcome, StoreError> {
        self.recurring.enqueue_initial(&self.store, now).await
    }
}

impl<S: JobStore, T: Tables, C: Clock> JobHandler for MaintenanceJob<S, T, C> {
    fn job_types(&self) -> &'static [&'static str] {
        &[MAINTENANCE_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        self.recurring.slot_of(job).map_err(|error| {
            JobError::permanent("invalid_maintenance_payload").log_cause(&error)
        })?;
        let report = self
            .maintenance
            .run(&self.clock, || cancellation.is_cancelled())
            .await;
        if !report.is_complete() {
            return Err(JobError::retryable("purge_incomplete"));
        }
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
mod tests;
