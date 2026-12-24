//! A claim that ends an expired last attempt while that attempt still works.
use super::*;

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler as _, JobLease, JobStore as _, NewJob,
    StoreError,
};
use fixture::Product;
use tokio::task::JoinHandle;

const WAIT_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);
const LEASE: Duration = Duration::from_secs(60);

/// The attempt holds the operation, and its own clock says that its lease still runs. The other
/// worker's clock is past the lease.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_past_the_lease_does_not_deadlock_with_the_last_attempt() -> TestResult {
    let expired = Expired::start("expired-export-key-01").await?;
    let working = expired.f.product.work_gate.lock().await;
    let attempt = expired.attempt();
    expired.wait_until_exporting().await?;

    let claim = expired.claim_after_the_lease();
    expired.wait_until_done_or_blocked(&claim).await?;
    drop(working);

    let attempt = attempt.await?;
    assert!(claim.await??.is_none(), "there is no other job");
    attempt?;
    assert_eq!(expired.operation_status().await?, "completed");
    assert_eq!(expired.f.job_count().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_fails_the_operation_once_the_expired_attempt_has_let_go_of_it() -> TestResult {
    let expired = Expired::start("expired-export-key-02").await?;
    let working = expired.f.product.work_gate.lock().await;
    let attempt = expired.attempt();
    expired.wait_until_exporting().await?;

    let passed = expired.claim_after_the_lease();
    expired.wait_until_done_or_blocked(&passed).await?;
    assert!(
        passed.is_finished(),
        "the claim waits for the operation that the attempt holds"
    );
    assert!(passed.await??.is_none());
    assert_eq!(expired.operation_status().await?, "pending");
    assert_eq!(expired.job_status().await?, "running");

    attempt.abort();
    assert!(attempt.await.is_err(), "the attempt was dropped");
    drop(working);
    expired.wait_until_the_operation_is_free().await?;
    assert!(expired.claim_after_the_lease().await??.is_none());
    assert_eq!(expired.operation_status().await?, "failed");
    assert_eq!(expired.job_status().await?, "failed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_does_not_wait_for_the_expired_attempt_of_a_cancelled_job() -> TestResult {
    let expired = Expired::start("expired-export-key-03").await?;
    let working = expired.f.product.work_gate.lock().await;
    let attempt = expired.attempt();
    expired.wait_until_exporting().await?;
    let jobs = PostgresJobStore::new(expired.f.pool.clone());
    assert!(
        jobs.request_cancellation(expired.job.id, expired.claimed_at)
            .await?
    );

    let passed = expired.claim_after_the_lease();
    expired.wait_until_done_or_blocked(&passed).await?;
    assert!(
        passed.is_finished(),
        "the claim waits for the operation that the attempt holds"
    );
    assert!(passed.await??.is_none());
    assert_eq!(expired.job_status().await?, "running");

    attempt.abort();
    assert!(attempt.await.is_err(), "the attempt was dropped");
    drop(working);
    expired.wait_until_the_operation_is_free().await?;
    assert!(expired.claim_after_the_lease().await??.is_none());
    assert_eq!(expired.operation_status().await?, "failed");
    assert_eq!(expired.job_status().await?, "cancelled");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_expired_job_without_a_valid_operation_id_does_not_stop_the_claims() -> TestResult {
    let f = Fixture::new(false).await?;
    let jobs = PostgresJobStore::new(f.pool.clone());
    let broken = NewJob::new(EXPORT_JOB_TYPE, json!({"operationId": "not-a-uuid"}), 1);
    let broken = jobs.enqueue(broken).await?.job.id;
    let now = Timestamp::now();
    assert!(
        jobs.claim("worker-a", &[EXPORT_JOB_TYPE], now, LEASE)
            .await?
            .is_some()
    );
    let next = jobs.enqueue(NewJob::new("other", json!({}), 1)).await?.job;
    let claimed = jobs
        .claim("worker-b", &["other"], now + LEASE, LEASE)
        .await?
        .ok_or("the other job was not claimed")?;
    assert_eq!(claimed.id, next.id);
    assert_eq!(job_status(&f, broken).await?, "failed");
    Ok(())
}

/// An export whose only attempt runs.
struct Expired {
    f: Fixture<Product>,
    operation: Uuid,
    job: ClaimedJob,
    claimed_at: Timestamp,
}

impl Expired {
    async fn start(key: &str) -> Result<Self, Box<dyn Error>> {
        let f = Fixture::with_exports(|config| config.max_attempts = 1).await?;
        let token = f.token("privacy", "data-subject.export")?;
        let (_, accepted) = post_export(&f, &token, key, &["erase@example.invalid"]).await?;
        let claimed_at = Timestamp::now();
        let job = PostgresJobStore::new(f.pool.clone())
            .claim("worker-a", &[EXPORT_JOB_TYPE], claimed_at, LEASE)
            .await?
            .ok_or("no job to claim")?;
        Ok(Self {
            f,
            operation: accepted.operation_id,
            job,
            claimed_at,
        })
    }

    fn attempt(&self) -> JoinHandle<Result<(), JobError>> {
        let handler =
            DataSubjectHandler::new(self.f.store.clone(), Arc::<Product>::clone(&self.f.product));
        let job = self.job.clone();
        let cancellation = JobCancellation::detached(JobLease::of(&job, "worker-a"));
        tokio::spawn(async move { handler.handle(&job, cancellation).await })
    }

    fn claim_after_the_lease(&self) -> JoinHandle<Result<Option<ClaimedJob>, StoreError>> {
        let jobs = PostgresJobStore::new(self.f.pool.clone());
        let now = self.claimed_at + LEASE;
        tokio::spawn(async move { jobs.claim("worker-b", &[EXPORT_JOB_TYPE], now, LEASE).await })
    }

    async fn wait_until_exporting(&self) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            while self.f.product.exports.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(POLL).await;
            }
        })
        .await?;
        Ok(())
    }

    async fn wait_until_done_or_blocked<T>(&self, claim: &JoinHandle<T>) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            while !claim.is_finished() && !self.a_session_waits_for_a_lock().await? {
                tokio::time::sleep(POLL).await;
            }
            Ok::<(), sqlx::Error>(())
        })
        .await??;
        Ok(())
    }

    async fn a_session_waits_for_a_lock(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')")
            .fetch_one(&self.f.pool)
            .await
    }

    async fn wait_until_the_operation_is_free(&self) -> TestResult {
        let mut transaction = self.f.pool.begin().await?;
        sqlx::query("SELECT id FROM data_subject_operations WHERE id = $1 FOR UPDATE")
            .bind(self.operation)
            .execute(&mut *transaction)
            .await?;
        transaction.rollback().await?;
        Ok(())
    }

    async fn operation_status(&self) -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM data_subject_operations WHERE id = $1")
            .bind(self.operation)
            .fetch_one(&self.f.pool)
            .await
    }

    async fn job_status(&self) -> Result<String, sqlx::Error> {
        job_status(&self.f, self.job.id).await
    }
}

async fn job_status<X>(f: &Fixture<X>, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
        .bind(id)
        .fetch_one(&f.pool)
        .await
}
