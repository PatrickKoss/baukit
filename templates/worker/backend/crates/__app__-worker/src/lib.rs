use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler, PostgresJobStore};
use baukit_ops::maintenance::{MAINTENANCE_JOB_TYPE, Maintenance, MaintenanceJob};
use baukit_telemetry::tracing;

use {{ context.app_crate }}_domain::{ITEM_CREATED_JOB_TYPE, ItemCreatedJob};

const JOB_TYPES: &[&str] = &[ITEM_CREATED_JOB_TYPE];

#[derive(Clone, Copy, Debug, Default)]
pub struct DemoJobHandler;

impl DemoJobHandler {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

/// Handles every job type of the worker: the demo job and the daily maintenance run.
#[derive(Clone, Debug)]
pub struct WorkerJobHandler {
    maintenance: MaintenanceJob<PostgresJobStore>,
}

impl WorkerJobHandler {
    /// # Errors
    ///
    /// The errors of [`MaintenanceJob::new`].
    pub fn new(maintenance: Maintenance, store: PostgresJobStore) -> Result<Self, JobError> {
        Ok(Self {
            maintenance: MaintenanceJob::new(maintenance, store)?,
        })
    }

    /// The daily maintenance run. Register it with `WorkerRunner::with_recurring` and enqueue its
    /// first slot at startup.
    #[must_use]
    pub const fn maintenance(&self) -> &MaintenanceJob<PostgresJobStore> {
        &self.maintenance
    }
}

impl JobHandler for WorkerJobHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &[ITEM_CREATED_JOB_TYPE, MAINTENANCE_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        if job.job_type == MAINTENANCE_JOB_TYPE {
            return self.maintenance.handle(job, cancellation).await;
        }
        DemoJobHandler.handle(job, cancellation).await
    }
}

impl JobHandler for DemoJobHandler {
    fn job_types(&self) -> &'static [&'static str] {
        JOB_TYPES
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        if job.job_type != ITEM_CREATED_JOB_TYPE {
            return Err(JobError::permanent("unsupported demo job type"));
        }
        if cancellation.is_cancelled() {
            return Err(JobError::retryable("demo job was cancelled"));
        }
        let payload: ItemCreatedJob = serde_json::from_value(job.payload.clone())
            .map_err(|_| JobError::permanent("invalid item-created payload"))?;
        tracing::info!(
            message = "demo item-created job handled",
            job_id = %job.id,
            item_id = %payload.item_id,
        );
        Ok(())
    }
}
