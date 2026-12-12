#![cfg(test)]
//! A pod whose clock runs behind the enqueuing pod's still claims, finishes, cancels and
//! requeues jobs, and `updated_at` never precedes `created_at`.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{
    FixedUtcInterval, Job, JobLease, JobStatus, JobStore, MemoryJobStore, PostgresJobStore,
    RecurringJob, ReleaseReason,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::Timestamp as SqlTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const SKEW: SignedDuration = SignedDuration::from_millis(5);
const WORKER: &str = "worker-behind";
const LEASE: Duration = Duration::from_millis(2);
const LEASE_EXPIRED: SignedDuration = SignedDuration::from_millis(3);

#[derive(Clone, Copy, Debug)]
enum Write {
    Claim,
    Complete,
    Cancel,
    Fail,
    Release,
    Requeue,
    RequestPendingCancellation,
    RequestRunningCancellation,
    SweepCancelled,
    SweepExhausted,
}

const WRITES: [(Write, JobStatus); 10] = [
    (Write::Claim, JobStatus::Running),
    (Write::Complete, JobStatus::Succeeded),
    (Write::Cancel, JobStatus::Cancelled),
    (Write::Fail, JobStatus::Failed),
    (Write::Release, JobStatus::Pending),
    (Write::Requeue, JobStatus::Pending),
    (Write::RequestPendingCancellation, JobStatus::Cancelled),
    (Write::RequestRunningCancellation, JobStatus::Running),
    (Write::SweepCancelled, JobStatus::Cancelled),
    (Write::SweepExhausted, JobStatus::Failed),
];

trait SkewStore: JobStore {
    async fn requeue(&self, job: &Job, now: Timestamp) -> Result<Vec<Uuid>, TestError>;
    async fn written(&self, id: Uuid) -> Result<(String, Timestamp), TestError>;
}

impl SkewStore for MemoryJobStore {
    async fn requeue(&self, job: &Job, now: Timestamp) -> Result<Vec<Uuid>, TestError> {
        Ok(self.requeue_failed_at(&job.job_type, &[job.id], now)?)
    }

    async fn written(&self, id: Uuid) -> Result<(String, Timestamp), TestError> {
        let jobs = self.jobs();
        let job = jobs.iter().find(|job| job.id == id).ok_or("job row")?;
        Ok((status_text(job.status)?, job.updated_at))
    }
}

impl SkewStore for PostgresJobStore {
    async fn requeue(&self, job: &Job, now: Timestamp) -> Result<Vec<Uuid>, TestError> {
        Ok(self
            .requeue_failed_at(&job.job_type, &[job.id], now)
            .await?)
    }

    async fn written(&self, id: Uuid) -> Result<(String, Timestamp), TestError> {
        let (status, updated_at): (String, SqlTimestamp) =
            sqlx::query_as("SELECT status, updated_at FROM job_outbox WHERE id = $1")
                .bind(id)
                .fetch_one(self.pool())
                .await?;
        Ok((status, updated_at.to_jiff()))
    }
}

fn status_text(status: JobStatus) -> Result<String, TestError> {
    let value = serde_json::to_value(status)?;
    Ok(value.as_str().ok_or("status text")?.to_owned())
}

/// Enqueues the current slot of a recurring job, which is ready before it was created.
async fn enqueue_slot(store: &impl JobStore, max_attempts: u32) -> Result<Job, TestError> {
    let interval = FixedUtcInterval::new(Duration::from_hours(1))?;
    let recurring = RecurringJob::new("clock.skew", interval, max_attempts);
    let created_at = Timestamp::from_second(1_800_000_060)?;
    let mut job = recurring.job_for(interval.slot_at(created_at)?);
    job.created_at = created_at;
    let job = store.enqueue(job).await?.job;
    assert!(job.run_after < job.created_at - SKEW);
    Ok(job)
}

async fn claim(
    store: &impl JobStore,
    job: &Job,
    now: Timestamp,
) -> Result<Option<JobLease>, TestError> {
    let claimed = store.claim(WORKER, &[&job.job_type], now, LEASE).await?;
    Ok(claimed.map(|job| JobLease::of(&job, WORKER)))
}

async fn perform(
    store: &impl SkewStore,
    write: Write,
    job: &Job,
    now: Timestamp,
) -> Result<(), TestError> {
    if matches!(write, Write::RequestPendingCancellation) {
        assert!(store.request_cancellation(job.id, now).await?);
        return Ok(());
    }
    let lease = claim(store, job, now).await?.ok_or("claim")?;
    match write {
        Write::Claim | Write::RequestPendingCancellation => {}
        Write::Complete => assert!(store.complete(&lease, now).await?),
        Write::Cancel => assert!(store.cancel(&lease, now).await?),
        Write::Fail => fail(store, &lease, now).await?,
        Write::Release => {
            let released = store
                .release(&lease, now, ReleaseReason::Shutdown, now)
                .await?;
            assert!(released.is_some());
        }
        Write::Requeue => {
            fail(store, &lease, now).await?;
            assert_eq!(store.requeue(job, now).await?, [job.id]);
        }
        Write::RequestRunningCancellation => {
            assert!(store.request_cancellation(job.id, now).await?);
        }
        Write::SweepCancelled => {
            assert!(store.request_cancellation(job.id, now).await?);
            assert_eq!(claim(store, job, now + LEASE_EXPIRED).await?, None);
        }
        Write::SweepExhausted => {
            assert_eq!(claim(store, job, now + LEASE_EXPIRED).await?, None);
        }
    }
    Ok(())
}

async fn fail(store: &impl JobStore, lease: &JobLease, now: Timestamp) -> Result<(), TestError> {
    let recorded = store
        .record_failure(lease, false, now, "handler failed", now)
        .await?;
    assert!(recorded.is_some());
    Ok(())
}

async fn assert_write_behind(
    store: &impl SkewStore,
    write: Write,
    expected: JobStatus,
) -> Result<(), TestError> {
    let job = enqueue_slot(store, 1).await?;
    perform(store, write, &job, job.created_at - SKEW)
        .await
        .map_err(|error| format!("{write:?}: {error}"))?;
    let (status, updated_at) = store.written(job.id).await?;
    assert_eq!(status, status_text(expected)?, "{write:?}");
    assert_eq!(updated_at, job.created_at, "{write:?}");
    Ok(())
}

#[tokio::test]
async fn memory_store_accepts_writes_from_a_clock_behind_the_enqueuer() -> Result<(), TestError> {
    for (write, expected) in WRITES {
        assert_write_behind(&MemoryJobStore::new(), write, expected).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_store_accepts_writes_from_a_clock_behind_the_enqueuer() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    let mut failures = Vec::new();
    for (write, expected) in WRITES {
        sqlx::query("TRUNCATE job_outbox").execute(&pool).await?;
        if let Err(error) = assert_write_behind(&store, write, expected).await {
            failures.push(error.to_string());
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    pool.close().await;
    drop(fixture);
    Ok(())
}
