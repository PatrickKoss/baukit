{% if context.auth_enabled %}use baukit_auth::{
    access::{Permission, Touches},
    client_grant::{RecheckError, recheck_started_job},
};
use baukit_core::clock::SystemClock;
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStore as _, PostgresJobStore,
};
{% else %}use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler, PostgresJobStore};
{% endif %}use baukit_ops::maintenance::{MAINTENANCE_JOB_TYPE, Maintenance, MaintenanceJob};
use baukit_telemetry::tracing;

{% if context.auth_enabled %}use {{ context.app_crate }}_ports::permissions::ITEMS_WRITE;
{% endif %}use {{ context.app_crate }}_ports::{ITEM_CREATED_JOB_TYPE, ItemCreatedJob};

const JOB_TYPES: &[&str] = &[ITEM_CREATED_JOB_TYPE];

{% if context.auth_enabled %}/// Every permission that some route or tool needs to start the job. It decides only for a job that an
/// older release queued without [`Requester::needed`]({{ context.app_crate }}_ports::Requester::needed).
const DECLARED_FOR_ITEM_CREATED: &[Permission] = &[ITEMS_WRITE];

#[derive(Clone, Debug)]
pub struct DemoJobHandler {
    store: PostgresJobStore,
}

impl DemoJobHandler {
    /// `store` holds the jobs and, in the same database, the credentials that asked for them.
    #[must_use]
    pub const fn new(store: PostgresJobStore) -> Self {
        Self { store }
    }

    /// Ends the job as cancelled when the token or the OAuth client that asked for it lost its
    /// permission in the meantime.
    ///
    /// A job that writes calls [`recheck_started_job`] in the transaction of that write instead. Name
    /// every object that the job touches. A credential that the user limited to other ones is refused.
    async fn check_requester(
        &self,
        job: &ClaimedJob,
        payload: &ItemCreatedJob,
    ) -> Result<(), JobError> {
        let Some(user_id) = payload.requested_by.user_id else {
            return Ok(());
        };
        let mut transaction = baukit_ops::begin(self.store.pool())
            .await
            .map_err(|error| JobError::retryable("credential_check_failed").log_cause(&error))?;
        let checked = recheck_started_job(
            &mut transaction,
            user_id,
            payload.requested_by.via,
            payload.requested_by.needed.as_ref(),
            DECLARED_FOR_ITEM_CREATED,
            &[Touches::new(ITEMS_WRITE, &[payload.item_id])],
            &SystemClock,
        )
        .await;
        drop(transaction);
        match checked {
            Ok(()) | Err(RecheckError::LimitReached(_)) => Ok(()),
            Err(error @ RecheckError::Database(_)) => {
                Err(JobError::retryable("credential_check_failed").log_cause(&error))
            }
            Err(_) => {
                self.store
                    .request_cancellation(job.id, jiff::Timestamp::now())
                    .await
                    .map_err(|error| {
                        JobError::retryable("cancellation_failed").log_cause(&error)
                    })?;
                Err(JobError::retryable("credential_revoked"))
            }
        }
    }
}
{% else %}#[derive(Clone, Copy, Debug, Default)]
pub struct DemoJobHandler;

impl DemoJobHandler {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}
{% endif %}
/// Handles every job type of the worker: the demo job and the daily maintenance run.
#[derive(Clone, Debug)]
pub struct WorkerJobHandler {
    maintenance: MaintenanceJob<PostgresJobStore>,
{% if context.auth_enabled %}    demo: DemoJobHandler,
{% endif %}}

impl WorkerJobHandler {
    /// # Errors
    ///
    /// The errors of [`MaintenanceJob::new`].
    pub fn new(maintenance: Maintenance, store: PostgresJobStore) -> Result<Self, JobError> {
        Ok(Self {
{% if context.auth_enabled %}            demo: DemoJobHandler::new(store.clone()),
{% endif %}            maintenance: MaintenanceJob::new(maintenance, store)?,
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
        {{ "self.demo" if context.auth_enabled else "DemoJobHandler" }}.handle(job, cancellation).await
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
            return Err(JobError::permanent("unsupported_job_type"));
        }
        if cancellation.is_cancelled() {
            return Err(JobError::retryable("job_cancelled"));
        }
        let payload: ItemCreatedJob =
            serde_json::from_value(job.payload.clone()).map_err(|error| {
                JobError::permanent("invalid_item_created_payload").log_cause(&error)
            })?;
{% if context.auth_enabled %}        self.check_requester(job, &payload).await?;
{% endif %}        tracing::info!(
            message = "demo item-created job handled",
            job_id = %job.id,
            item_id = %payload.item_id,
        );
        Ok(())
    }
}
