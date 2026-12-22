//! Exports and erasures that take longer than one lease.
use super::*;

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobHandler as _, JobLease, JobStore as _, NewJob, WorkerConfig,
};
use fixture::{Product, fast_worker};

const SHORT_LEASE: Duration = Duration::from_secs(2);
const LONG_WORK_MILLIS: u64 = 5_000;
const WAIT_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);
const CLAIM_LEASE: Duration = Duration::from_secs(60);
const EXPORTED_CATEGORIES: i64 = 3;

fn short_lease_worker() -> WorkerConfig {
    WorkerConfig {
        lease_duration: SHORT_LEASE,
        ..fast_worker()
    }
}

/// Runs the worker while every attempt takes [`LONG_WORK_MILLIS`].
async fn run_long<X: DataSubjectExportProduct>(
    f: &Fixture<X>,
    id: Uuid,
) -> Result<OperationResource, Box<dyn Error>> {
    f.product
        .work_millis
        .store(LONG_WORK_MILLIS, Ordering::SeqCst);
    f.run_until_with(id, short_lease_worker(), WAIT_LIMIT).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_that_outlasts_its_lease_finishes_in_one_attempt() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) =
        post_export(&f, &token, "long-export-key-01", &["erase@example.invalid"]).await?;
    let exported = run_long(&f, accepted.operation_id).await?;
    assert_eq!(exported.status, OperationStatus::Completed);
    assert_eq!(f.product.exports.load(Ordering::SeqCst), 1);
    assert_eq!(export_parts(&f).await?, EXPORTED_CATEGORIES);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_that_outlasts_its_lease_finishes_in_one_attempt() -> TestResult {
    let f = Fixture::new(false).await?;
    let token = f.token("privacy", "data-subject.erase")?;
    let (_, accepted) = f
        .post(
            &token,
            "long-erasure-key-01",
            request_body(&["erase@example.invalid"]),
        )
        .await?;
    let erased = run_long(&f, accepted.operation_id).await?;
    assert_eq!(erased.status, OperationStatus::Completed);
    assert_eq!(f.product.erases.load(Ordering::SeqCst), 1);
    assert_eq!(f.subject_count().await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_attempt_whose_job_another_worker_claimed_writes_no_result() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let jobs = PostgresJobStore::new(f.pool.clone());
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) =
        post_export(&f, &token, "long-export-key-02", &["erase@example.invalid"]).await?;
    let now = Timestamp::now();
    let first = claim(&jobs, "worker-a", now).await?;

    let working = f.product.work_gate.lock().await;
    let stale = start(&f, first, "worker-a");
    wait_until_exporting(&f).await?;
    let second = claim(
        &jobs,
        "worker-b",
        now + SignedDuration::try_from(CLAIM_LEASE)?,
    )
    .await?;
    assert_eq!(second.attempts, 2);
    drop(working);

    assert!(!stale.await?, "the first attempt lost its lease");
    assert_eq!(
        operation_status(&f, accepted.operation_id).await?,
        "pending"
    );
    assert_eq!(export_parts(&f).await?, 0);
    assert!(start(&f, second, "worker-b").await?);
    assert_eq!(
        operation_status(&f, accepted.operation_id).await?,
        "completed"
    );
    assert_eq!(export_parts(&f).await?, EXPORTED_CATEGORIES);
    assert_eq!(f.job_count().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_attempt_whose_job_was_cancelled_writes_no_result() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let jobs = PostgresJobStore::new(f.pool.clone());
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) =
        post_export(&f, &token, "long-export-key-03", &["erase@example.invalid"]).await?;
    let now = Timestamp::now();
    let job = claim(&jobs, "worker-a", now).await?;
    let id = job.id;

    let working = f.product.work_gate.lock().await;
    let cancelled = start(&f, job, "worker-a");
    wait_until_exporting(&f).await?;
    assert!(
        tokio::time::timeout(WAIT_LIMIT, jobs.request_cancellation(id, now)).await??,
        "the request does not wait for the export"
    );
    drop(working);

    assert!(!cancelled.await?, "a cancelled attempt cannot complete");
    assert_eq!(
        operation_status(&f, accepted.operation_id).await?,
        "pending"
    );
    assert_eq!(export_parts(&f).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_purge_does_not_wait_for_an_execution_that_holds_the_operation() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) =
        post_export(&f, &token, "long-export-key-04", &["erase@example.invalid"]).await?;
    let id = accepted.operation_id;
    f.run_until_settled(&[id]).await?;
    sqlx::query(
        "UPDATE data_subject_operations SET purge_after = now() - interval '1 day' WHERE id = $1",
    )
    .bind(id)
    .execute(&f.pool)
    .await?;
    PostgresJobStore::new(f.pool.clone())
        .enqueue(NewJob::new(EXPORT_JOB_TYPE, json!({}), 3).idempotency_key(id.to_string()))
        .await?;

    let mut execution = f.pool.begin().await?;
    sqlx::query("SELECT id FROM data_subject_operations WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *execution)
        .await?;
    let skipped =
        tokio::time::timeout(WAIT_LIMIT, f.store.purge_expired(Timestamp::now(), 1)).await??;
    assert_eq!(skipped, 0);
    assert_eq!(f.job_count().await?, 1);
    execution.commit().await?;

    assert_eq!(f.store.purge_expired(Timestamp::now(), 1).await?, 1);
    assert_eq!(f.job_count().await?, 0);
    Ok(())
}

async fn claim(
    jobs: &PostgresJobStore,
    worker: &str,
    now: Timestamp,
) -> Result<ClaimedJob, Box<dyn Error>> {
    jobs.claim(worker, &[EXPORT_JOB_TYPE], now, CLAIM_LEASE)
        .await?
        .ok_or_else(|| "no job to claim".into())
}

/// Runs one attempt as the runner would, without renewals. The task returns whether it succeeded.
fn start(f: &Fixture<Product>, job: ClaimedJob, worker: &str) -> tokio::task::JoinHandle<bool> {
    let handler = DataSubjectHandler::new(f.store.clone(), Arc::<Product>::clone(&f.product));
    let cancellation = JobCancellation::detached(JobLease::of(&job, worker));
    tokio::spawn(async move { handler.handle(&job, cancellation).await.is_ok() })
}

async fn wait_until_exporting(f: &Fixture<Product>) -> TestResult {
    tokio::time::timeout(WAIT_LIMIT, async {
        while f.product.exports.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(POLL).await;
        }
    })
    .await?;
    Ok(())
}

async fn operation_status(f: &Fixture<Product>, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM data_subject_operations WHERE id = $1")
        .bind(id)
        .fetch_one(&f.pool)
        .await
}

async fn export_parts(f: &Fixture<Product>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM data_subject_export_parts")
        .fetch_one(&f.pool)
        .await
}
