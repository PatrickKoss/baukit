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

/// The attempt's own clock says that its lease still runs. The other worker's clock is past the lease.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_past_the_lease_ends_the_last_attempt_while_it_works() -> TestResult {
    let expired = Expired::start("expired-export-key-01").await?;
    let working = expired.f.product.work_gate.lock().await;
    let attempt = expired.attempt();
    expired.wait_until_exporting().await?;

    let claim = expired.claim_after_the_lease();
    expired.wait_until_done_or_blocked(&claim).await?;
    drop(working);

    assert!(attempt.await?.is_err(), "the attempt lost its lease");
    assert!(claim.await??.is_none(), "there is no other job");
    assert_eq!(expired.operation_status().await?, "failed");
    assert_eq!(expired.job_status().await?, "failed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_fails_the_operation_once_an_older_worker_has_let_go_of_it() -> TestResult {
    let expired = Expired::start("expired-export-key-02").await?;
    expired.assert_claims_leave_a_held_operation("failed").await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_claim_does_not_wait_for_an_older_worker_with_a_cancelled_job() -> TestResult {
    let expired = Expired::start("expired-export-key-03").await?;
    let jobs = PostgresJobStore::new(expired.f.pool.clone());
    assert!(
        jobs.request_cancellation(expired.job.id, expired.claimed_at)
            .await?
    );
    expired
        .assert_claims_leave_a_held_operation("cancelled")
        .await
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

    /// Workers up to 0.51 hold the row of the operation for the whole attempt.
    async fn assert_claims_leave_a_held_operation(&self, job_status: &str) -> TestResult {
        let mut older_worker = self.f.pool.begin().await?;
        sqlx::query("SELECT id FROM data_subject_operations WHERE id = $1 FOR UPDATE")
            .bind(self.operation)
            .execute(&mut *older_worker)
            .await?;
        let passed = self.claim_after_the_lease();
        self.wait_until_done_or_blocked(&passed).await?;
        assert!(passed.is_finished(), "the claim waits for the operation");
        assert!(passed.await??.is_none());
        assert_eq!(self.operation_status().await?, "pending");
        assert_eq!(self.job_status().await?, "running");

        older_worker.rollback().await?;
        assert!(self.claim_after_the_lease().await??.is_none());
        assert_eq!(self.operation_status().await?, "failed");
        assert_eq!(self.job_status().await?, job_status);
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
