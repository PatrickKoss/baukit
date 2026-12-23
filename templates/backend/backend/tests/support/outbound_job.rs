use std::{error::Error, sync::Arc, time::Duration};

use baukit_egress::{AddressPolicy, EgressOptions, EgressRequest, GuardedClient};
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, PostgresJobStore, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use sqlx::PgPool;
use url::Url;

const RUN_BUDGET: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(20);

/// Makes one outbound call from inside every job attempt, then hands the job to the product handler.
///
/// The product handlers make no outbound call themselves, so the test adds one to prove that a
/// job's `traceparent` reaches the next hop.
pub struct OutboundJob<H> {
    inner: Arc<H>,
    client: GuardedClient,
    url: Url,
}

impl<H: JobHandler> OutboundJob<H> {
    pub fn new(inner: Arc<H>, url: &str) -> Result<Self, Box<dyn Error>> {
        let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
        Ok(Self {
            inner,
            client: GuardedClient::new("conformance-receiver", options)?,
            url: Url::parse(url)?,
        })
    }
}

impl<H: JobHandler> JobHandler for OutboundJob<H> {
    fn job_types(&self) -> &'static [&'static str] {
        self.inner.job_types()
    }

    fn finishes_despite_cancellation(&self, job_type: &str) -> bool {
        self.inner.finishes_despite_cancellation(job_type)
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        self.client
            .execute(EgressRequest::post(self.url.clone()))
            .await
            .map_err(|_| JobError::retryable("the outbound conformance call failed"))?;
        self.inner.handle(job, cancellation).await
    }
}

/// Runs `handler` until every queued job has succeeded.
pub async fn run_until_drained<H: JobHandler>(
    pool: &PgPool,
    handler: Arc<H>,
) -> Result<(), Box<dyn Error>> {
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool.clone())),
        handler,
        WorkerConfig {
            worker_id: "conformance-worker".to_owned(),
            poll_interval: POLL,
            ..WorkerConfig::default()
        },
    )?;
    let shutdown = ShutdownToken::new(Duration::from_secs(2));
    let task = tokio::spawn(runner.run(shutdown.clone()));
    let drained = tokio::time::timeout(RUN_BUDGET, async {
        loop {
            let pending: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM job_outbox WHERE status <> 'succeeded' AND run_after <= now()",
            )
            .fetch_one(pool)
            .await?;
            if pending == 0 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    drained??;
    Ok(())
}
