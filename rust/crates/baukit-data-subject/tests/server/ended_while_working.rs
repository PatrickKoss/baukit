//! A job that somebody ends while an attempt still works on its operation.
use super::*;

use baukit_jobs::{
    ClaimedJob, FailureDisposition, JobCancellation, JobHandler as _, JobLease, StoreError,
};
use fixture::Product;
use tokio::task::JoinHandle;

const WORKER: &str = "worker-a";
const SUBJECT: &str = "erase@example.invalid";
const LEASE: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);

/// Holds the next statement that updates jobs between its snapshot and its first row, where a busy
/// server can stop it too. Later statements pass.
const STALL_THE_NEXT_UPDATE: &str = "
CREATE SEQUENCE stalled_updates;
CREATE FUNCTION stall_the_next_update() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF nextval('stalled_updates') = 1 THEN
        PERFORM pg_advisory_xact_lock_shared(1);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER stall_the_next_update BEFORE UPDATE ON job_outbox
    FOR EACH STATEMENT EXECUTE FUNCTION stall_the_next_update();";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_failure_of_the_last_export_attempt_does_not_deadlock_with_it() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(&f, &token, "ended-export-key-01", &[SUBJECT]).await?;
    let working = Working {
        job: claim(&f, EXPORT_JOB_TYPE).await?,
        operation: accepted.operation_id,
        f,
    };
    working.assert_failure_beside_the_attempt().await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_failure_of_the_last_erasure_attempt_does_not_deadlock_with_it() -> TestResult {
    let f = Fixture::new(true).await?;
    let token = f.token("privacy", "data-subject.erase")?;
    let (_, accepted) = f
        .post(&token, "ended-erasure-key-01", request_body(&[SUBJECT]))
        .await?;
    let working = Working {
        job: claim(&f, ERASURE_JOB_TYPE).await?,
        operation: accepted.operation_id,
        f,
    };
    let subjects = working.f.subject_count().await?;
    working.assert_failure_beside_the_attempt().await?;
    assert_eq!(working.f.subject_count().await?, subjects);
    Ok(())
}

/// The completion of the first attempt has its snapshot from before the job went back to pending.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cancellation_of_the_pending_job_does_not_deadlock_with_a_stale_attempt() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(&f, &token, "ended-export-key-02", &[SUBJECT]).await?;
    let working = Working {
        job: claim(&f, EXPORT_JOB_TYPE).await?,
        operation: accepted.operation_id,
        f,
    };
    let gate = working.f.product.work_gate.lock().await;
    let attempt = working.attempt();
    working.wait_until_working().await?;
    sqlx::raw_sql(STALL_THE_NEXT_UPDATE)
        .execute(&working.f.pool)
        .await?;
    let mut stall = working.f.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(1)")
        .execute(&mut *stall)
        .await?;
    drop(gate);
    working.wait_for_lock_waits(1, || false).await?;
    assert_eq!(
        working.fail(true).await??,
        Some(FailureDisposition::Retry),
        "the job is pending again"
    );

    let cancellation = working.cancel();
    working
        .wait_for_lock_waits(2, || cancellation.is_finished())
        .await?;
    stall.rollback().await?;

    let attempt = attempt.await?;
    assert!(cancellation.await??, "the job was cancelled");
    assert!(!attempt, "the attempt lost its lease");
    working.assert_ended_as("cancelled").await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_next_attempt_starts_its_work_once_the_stale_one_has_ended() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(&f, &token, "ended-export-key-03", &[SUBJECT]).await?;
    let mut working = Working {
        job: claim(&f, EXPORT_JOB_TYPE).await?,
        operation: accepted.operation_id,
        f,
    };
    let product = Arc::clone(&working.f.product);
    let gate = product.work_gate.lock().await;
    let stale = working.attempt();
    working.wait_until_working().await?;
    assert_eq!(working.fail(true).await??, Some(FailureDisposition::Retry));
    working.job = claim(&working.f, EXPORT_JOB_TYPE).await?;
    let next = working.attempt();
    let exports = || product.exports.load(Ordering::SeqCst);
    working.wait_for_lock_waits(1, || exports() > 1).await?;
    assert_eq!(exports(), 1, "both attempts work at once");
    drop(gate);

    assert!(!stale.await?, "the stale attempt lost its lease");
    assert!(next.await?);
    assert_eq!(exports(), 2);
    Ok(())
}

struct Working<X> {
    f: Fixture<X>,
    job: ClaimedJob,
    operation: Uuid,
}

impl<X: DataSubjectExportProduct> Working<X> {
    async fn assert_failure_beside_the_attempt(&self) -> TestResult {
        let gate = self.f.product.work_gate.lock().await;
        let attempt = self.attempt();
        self.wait_until_working().await?;
        let failure = self.fail(false);
        self.wait_for_lock_waits(1, || failure.is_finished())
            .await?;
        drop(gate);

        let attempt = attempt.await?;
        assert_eq!(failure.await??, Some(FailureDisposition::Failed));
        assert!(!attempt, "the attempt lost its lease");
        self.assert_ended_as("failed").await
    }

    /// The task returns whether the attempt succeeded.
    fn attempt(&self) -> JoinHandle<bool> {
        let handler =
            DataSubjectHandler::new(self.f.store.clone(), Arc::<Product>::clone(&self.f.product));
        let job = self.job.clone();
        let cancellation = JobCancellation::detached(JobLease::of(&job, WORKER));
        tokio::spawn(async move { handler.handle(&job, cancellation).await.is_ok() })
    }

    /// Records a failure as the worker does once it has given up on the attempt.
    fn fail(&self, retryable: bool) -> JoinHandle<Result<Option<FailureDisposition>, StoreError>> {
        let jobs = PostgresJobStore::new(self.f.pool.clone());
        let lease = JobLease::of(&self.job, WORKER);
        tokio::spawn(async move {
            let now = Timestamp::now();
            jobs.record_failure(&lease, retryable, now, "job_timed_out", now)
                .await
        })
    }

    fn cancel(&self) -> JoinHandle<Result<bool, StoreError>> {
        let jobs = PostgresJobStore::new(self.f.pool.clone());
        let id = self.job.id;
        tokio::spawn(async move { jobs.request_cancellation(id, Timestamp::now()).await })
    }

    async fn wait_until_working(&self) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            let product = &self.f.product;
            while product.exports.load(Ordering::SeqCst) + product.erases.load(Ordering::SeqCst)
                == 0
            {
                tokio::time::sleep(POLL).await;
            }
        })
        .await?;
        Ok(())
    }

    /// Returns once `expected` sessions wait for a lock, or `done` says that none will.
    async fn wait_for_lock_waits(&self, expected: i64, done: impl Fn() -> bool) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            while !done()
                && sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
                    .fetch_one(&self.f.pool)
                    .await?
                    < expected
            {
                tokio::time::sleep(POLL).await;
            }
            Ok::<(), sqlx::Error>(())
        })
        .await??;
        Ok(())
    }

    async fn assert_ended_as(&self, job_status: &str) -> TestResult {
        let ended: (String, String) = sqlx::query_as("SELECT operation.status, job.status FROM data_subject_operations AS operation JOIN job_outbox AS job ON job.idempotency_key = operation.id::text WHERE operation.id = $1")
            .bind(self.operation)
            .fetch_one(&self.f.pool)
            .await?;
        assert_eq!(ended, ("failed".to_owned(), job_status.to_owned()));
        Ok(())
    }
}

async fn claim<X>(f: &Fixture<X>, job_type: &str) -> Result<ClaimedJob, Box<dyn Error>> {
    PostgresJobStore::new(f.pool.clone())
        .claim(WORKER, &[job_type], Timestamp::now(), LEASE)
        .await?
        .ok_or_else(|| "no job to claim".into())
}
