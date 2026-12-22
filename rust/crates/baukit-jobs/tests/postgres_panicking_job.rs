#![cfg(test)]
use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobStore as _, NewJob, PostgresJobStore,
    WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use serde_json::Value;
use sqlx::{PgPool, Row as _, postgres::PgRow};
use tokio::{sync::Notify, task::JoinHandle};
use uuid::Uuid;

const WAIT_LIMIT: Duration = Duration::from_secs(20);
const LEASE: Duration = Duration::from_secs(120);
const _: () = assert!(WAIT_LIMIT.as_secs() < LEASE.as_secs());
const PANICKING: &str = "panicking.job";
const WAITING: &str = "waiting.job";
const PANIC_TEXT: &str = "ada@example.org";
const MAX_ATTEMPTS: u32 = 2;

struct JobRow {
    status: String,
    attempts: i32,
    failure_reason: Option<String>,
    last_error: Option<String>,
    locked_by: Option<String>,
}

impl JobRow {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            status: row.try_get("status")?,
            attempts: row.try_get("attempts")?,
            failure_reason: row.try_get("failure_reason")?,
            last_error: row.try_get("last_error")?,
            locked_by: row.try_get("locked_by")?,
        })
    }
}

#[derive(Default)]
struct Handler {
    waiting_job_runs: Notify,
    release: Notify,
}

impl JobHandler for Handler {
    fn job_types(&self) -> &'static [&'static str] {
        &[PANICKING, WAITING]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        assert_ne!(job.job_type, PANICKING, "{PANIC_TEXT}");
        self.waiting_job_runs.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_panicking_job_fails_while_the_worker_keeps_its_other_jobs() -> Result<(), Box<dyn Error>>
{
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let postgres = baukit_test::start_postgres_with_migrations(&migrations).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let store = Arc::new(PostgresJobStore::new(pool.clone()));
    let handler = Arc::new(Handler::default());
    let shutdown = ShutdownToken::new(WAIT_LIMIT);
    let config = WorkerConfig {
        concurrency: 2,
        lease_duration: LEASE,
        poll_interval: Duration::from_millis(10),
        retry_initial: Duration::from_millis(1),
        retry_max: Duration::from_millis(5),
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(Arc::clone(&store), Arc::clone(&handler), config)?;
    let worker = tokio::spawn(runner.run(shutdown.clone()));

    let running = enqueue(&store, WAITING).await?;
    tokio::time::timeout(WAIT_LIMIT, handler.waiting_job_runs.notified()).await?;
    let panicking = enqueue(&store, PANICKING).await?;

    let failed = ended(&pool, &worker, panicking).await?;
    assert_eq!(failed.status, "failed");
    assert_eq!(failed.attempts, i32::try_from(MAX_ATTEMPTS)?);
    assert_eq!(failed.failure_reason.as_deref(), Some("attempts_exhausted"));
    assert_eq!(failed.last_error.as_deref(), Some("panicked"));
    assert_eq!(failed.locked_by, None);

    handler.release.notify_one();
    let finished = ended(&pool, &worker, running).await?;
    assert_eq!(finished.status, "succeeded");
    assert_eq!(finished.attempts, 1);

    handler.release.notify_one();
    let third = enqueue(&store, WAITING).await?;
    assert_eq!(ended(&pool, &worker, third).await?.status, "succeeded");

    shutdown.trigger();
    worker.await??;
    Ok(())
}

async fn enqueue(store: &PostgresJobStore, job_type: &str) -> Result<Uuid, Box<dyn Error>> {
    let job = NewJob::new(job_type, Value::Null, MAX_ATTEMPTS);
    Ok(store.enqueue(job).await?.job.id)
}

async fn ended<E>(
    pool: &PgPool,
    worker: &JoinHandle<Result<(), E>>,
    id: Uuid,
) -> Result<JobRow, Box<dyn Error>> {
    tokio::time::timeout(WAIT_LIMIT, async {
        loop {
            let row = sqlx::query(
                "SELECT status, attempts, failure_reason, last_error, locked_by FROM job_outbox WHERE id = $1",
            )
            .bind(id)
            .fetch_one(pool)
            .await?;
            let row = JobRow::from_row(&row)?;
            if !matches!(row.status.as_str(), "pending" | "running") {
                return Ok(row);
            }
            assert!(!worker.is_finished(), "the worker stopped");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}
