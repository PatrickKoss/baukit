#![cfg(test)]
//! Cancelling the identity job does not cancel the erasure: the job and its operation end failed,
//! and the operator's requeue completes them.
use std::{sync::Arc, time::Duration};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureAudit, ErasureState, ErasureStore, IDENTITY_DELETE_JOB_TYPE, IdentityAccountDeleter,
    IdentityDeletionError, IdentityDeletionHandler, POSTGRES_CANCELLED_JOB_MIGRATION_SQL,
    ProductErasure,
};
use baukit_jobs::{
    CancellationOutcome, JobLease, JobStore, PostgresJobStore, WorkerConfig, WorkerRunner,
};
use baukit_runtime::ShutdownToken;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::operator_requeue::{
    DELETED, Erasure, LEASE, NoProduct, Operator, PROVIDER, SUBJECT, TestError, UNAVAILABLE,
    WORKER, insert_operation, memory, state,
};
use crate::postgres_database::database;

const CANCELLED: &str = "identity deletion job cancelled";
const POLL: Duration = Duration::from_millis(10);
/// Many cancellation polls, so a runner that drops its handler has done so.
const REQUEST_SEEN: Duration = Duration::from_millis(200);
const WAIT: Duration = Duration::from_secs(20);

/// The public ways to cancel a job.
#[derive(Clone, Copy, Debug)]
enum Route {
    Id,
    Key,
    KeyPrefix,
}

const ROUTES: [Route; 3] = [Route::Id, Route::Key, Route::KeyPrefix];

impl Route {
    async fn cancel(
        self,
        pool: &sqlx::PgPool,
        erasure: &Erasure<impl Operator>,
        running: bool,
    ) -> Result<(), TestError> {
        let jobs = PostgresJobStore::new(pool.clone());
        if matches!(self, Self::Id) {
            assert!(
                jobs.request_cancellation(erasure.job_id, erasure.now)
                    .await?
            );
            return Ok(());
        }
        let key = erasure.operation_id.to_string();
        let kind = IDENTITY_DELETE_JOB_TYPE;
        let mut transaction = pool.begin().await?;
        let outcome = if matches!(self, Self::Key) {
            jobs.request_cancellation_by_key_in_transaction(
                &mut transaction,
                kind,
                &key,
                erasure.now,
            )
            .await?
        } else {
            let prefix = key.get(..18).ok_or("a uuid has 36 characters")?;
            jobs.request_cancellation_by_key_prefix_in_transaction(
                &mut transaction,
                kind,
                prefix,
                erasure.now,
            )
            .await?
        };
        transaction.commit().await?;
        let expected = CancellationOutcome {
            cancelled_pending: u64::from(!running),
            cancellation_requested_running: u64::from(running),
        };
        assert_eq!(outcome, expected, "{self:?}");
        Ok(())
    }
}

/// The failed erasure and its job, then the repair every failed job has.
async fn assert_failed_and_repairable<S>(mut erasure: Erasure<S>) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    erasure.assert_state(ErasureState::Failed, false).await?;
    let depth = erasure
        .jobs
        .queue_depth(&[IDENTITY_DELETE_JOB_TYPE])
        .await?;
    assert_eq!((depth.pending, depth.running, depth.failed), (0, 0, 1));
    erasure.provider.answers(DELETED);
    erasure.requeue().await?;
    assert_eq!(erasure.attempt().await?, (1, true));
    erasure.assert_state(ErasureState::Completed, true).await
}

async fn postgres_erasure() -> Result<
    (
        impl Sized,
        sqlx::PgPool,
        Erasure<baukit_erasure::PostgresErasureStore>,
    ),
    TestError,
> {
    let (container, pool, store) = database().await?;
    let mut erasure = Erasure::pending(store).await?;
    erasure.job_id = sqlx::query_scalar("SELECT id FROM job_outbox")
        .fetch_one(&pool)
        .await?;
    Ok((container, pool, erasure))
}

async fn last_error(pool: &sqlx::PgPool) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    sqlx::query_as("SELECT failure_reason, last_error FROM job_outbox")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_cancelled_pending_job_fails_the_erasure() -> Result<(), TestError> {
    for route in ROUTES {
        let (_container, pool, erasure) = postgres_erasure().await?;
        route.cancel(&pool, &erasure, false).await?;
        assert_eq!(
            last_error(&pool).await?,
            (Some("permanent".into()), Some(CANCELLED.into()))
        );
        assert_failed_and_repairable(erasure).await?;
    }
    Ok(())
}

#[tokio::test]
async fn memory_cancelled_pending_job_fails_the_erasure() -> Result<(), TestError> {
    let mut erasure = Erasure::pending(memory().await?).await?;
    let job = erasure.jobs.jobs().pop().ok_or("no identity job")?;
    erasure.job_id = job.id;
    assert!(
        erasure
            .jobs
            .request_cancellation(job.id, erasure.now)
            .await?
    );
    erasure.assert_state(ErasureState::Failed, false).await?;
    let job = erasure.jobs.jobs().pop().ok_or("no identity job")?;
    assert_eq!(job.last_error.as_deref(), Some(CANCELLED));
    assert_failed_and_repairable(erasure).await
}

/// The worker holding the cancelled job dies, so the next claim's sweep ends it.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_cancelled_job_of_a_dead_worker_fails_the_erasure() -> Result<(), TestError> {
    for route in ROUTES {
        let (_container, pool, mut erasure) = postgres_erasure().await?;
        let types = [IDENTITY_DELETE_JOB_TYPE];
        let claimed = erasure
            .jobs
            .claim(WORKER, &types, erasure.now, LEASE)
            .await?;
        assert!(claimed.is_some());
        route.cancel(&pool, &erasure, true).await?;
        erasure.assert_state(ErasureState::Pending, false).await?;
        erasure.now += LEASE;
        let swept = erasure
            .jobs
            .claim(WORKER, &types, erasure.now, LEASE)
            .await?;
        assert!(swept.is_none(), "{swept:?}");
        assert_failed_and_repairable(erasure).await?;
    }
    Ok(())
}

/// A provider that holds each deletion until the test lets it answer.
struct HeldProvider {
    asked: Semaphore,
    answer: Semaphore,
    result: Result<(), IdentityDeletionError>,
}

impl IdentityAccountDeleter for HeldProvider {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        self.asked.add_permits(1);
        let _answered = self.answer.acquire().await;
        self.result
    }
}

/// A runner whose provider answers after the cancellation request of its running job.
async fn answer_after_the_request<S>(
    mut erasure: Erasure<S>,
    result: Result<(), IdentityDeletionError>,
    expected: ErasureState,
) -> Result<Erasure<S>, TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let provider = Arc::new(HeldProvider {
        asked: Semaphore::new(0),
        answer: Semaphore::new(0),
        result,
    });
    let runner = WorkerRunner::new(
        Arc::new(erasure.store.jobs()),
        Arc::new(IdentityDeletionHandler::new(
            erasure.store.clone(),
            PROVIDER.into(),
            Arc::clone(&provider),
        )),
        WorkerConfig {
            poll_interval: POLL,
            idle_poll_max: POLL,
            cancellation_poll_interval: POLL,
            ..WorkerConfig::default()
        },
    )?;
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = tokio::spawn(runner.run(shutdown.clone()));
    let _asked = tokio::time::timeout(WAIT, provider.asked.acquire()).await??;
    let now = jiff::Timestamp::now();
    assert!(
        erasure
            .jobs
            .request_cancellation(erasure.job_id, now)
            .await?
    );
    tokio::time::sleep(REQUEST_SEEN).await;
    provider.answer.add_permits(1);
    tokio::time::timeout(WAIT, async {
        loop {
            let receipt = erasure.store.status(SUBJECT, erasure.operation_id).await?;
            if receipt.is_some_and(|receipt| receipt.status != ErasureState::Pending) {
                return Ok::<_, TestError>(());
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await??;
    shutdown.trigger();
    worker.await??;
    let admitted = expected == ErasureState::Completed;
    erasure.assert_state(expected, admitted).await?;
    erasure.now = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
    Ok(erasure)
}

const NOT_DELETED: [IdentityDeletionError; 3] = [
    IdentityDeletionError::Retryable,
    IdentityDeletionError::Permanent,
    IdentityDeletionError::Unavailable { retry_after: POLL },
];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_account_deleted_after_the_request_completes_the_erasure() -> Result<(), TestError>
{
    let (_container, _pool, erasure) = postgres_erasure().await?;
    answer_after_the_request(erasure, Ok(()), ErasureState::Completed).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_attempt_that_fails_after_the_request_fails_the_erasure() -> Result<(), TestError>
{
    for error in NOT_DELETED {
        let (_container, _pool, erasure) = postgres_erasure().await?;
        let failed = answer_after_the_request(erasure, Err(error), ErasureState::Failed).await?;
        assert_failed_and_repairable(failed).await?;
    }
    Ok(())
}

#[tokio::test]
async fn memory_attempt_after_the_request_ends_the_erasure() -> Result<(), TestError> {
    let outcomes = NOT_DELETED.map(Err).into_iter().chain([Ok(())]);
    for result in outcomes {
        let mut erasure = Erasure::pending(memory().await?).await?;
        erasure.job_id = erasure.jobs.jobs().pop().ok_or("no identity job")?.id;
        if result.is_ok() {
            answer_after_the_request(erasure, result, ErasureState::Completed).await?;
        } else {
            let failed = answer_after_the_request(erasure, result, ErasureState::Failed).await?;
            assert_failed_and_repairable(failed).await?;
        }
    }
    Ok(())
}

/// The runner stops waiting for a handler that outlived its timeout and cancels the job itself.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_job_the_runner_cancels_fails_the_erasure() -> Result<(), TestError> {
    let (_container, pool, erasure) = postgres_erasure().await?;
    erasure.provider.answers(UNAVAILABLE);
    let types = [IDENTITY_DELETE_JOB_TYPE];
    let claimed = erasure
        .jobs
        .claim(WORKER, &types, erasure.now, LEASE)
        .await?;
    let job = claimed.ok_or("no identity job to claim")?;
    Route::Id.cancel(&pool, &erasure, true).await?;
    let lease = JobLease::new(job.id, WORKER, job.attempts);
    assert!(erasure.jobs.cancel(&lease, erasure.now).await?);
    assert_failed_and_repairable(erasure).await
}

/// Rows as releases without migration 0007 left them. A second run changes nothing.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_migration_repairs_operations_a_cancellation_left_pending() -> Result<(), TestError> {
    let (_container, pool, _store) = database().await?;
    sqlx::raw_sql("DROP TRIGGER erasure_job_cancelled ON job_outbox")
        .execute(&pool)
        .await?;
    let cancelled = insert_operation(&pool, "pending", "cancelled").await?;
    let purged = insert_operation(&pool, "pending", "cancelled").await?;
    let waiting = insert_operation(&pool, "pending", "pending").await?;
    let running = insert_operation(&pool, "pending", "running").await?;
    let completed = insert_operation(&pool, "completed", "cancelled").await?;
    sqlx::query("DELETE FROM job_outbox WHERE lower(payload->>'operationId') = $1::text")
        .bind(purged.to_string())
        .execute(&pool)
        .await?;

    for _ in 0..2 {
        sqlx::raw_sql(POSTGRES_CANCELLED_JOB_MIGRATION_SQL)
            .execute(&pool)
            .await?;
        for (operation, expected_state, expected_job) in [
            (cancelled, "failed", Some("failed")),
            (purged, "failed", None),
            (waiting, "pending", Some("pending")),
            (running, "pending", Some("running")),
            (completed, "completed", Some("cancelled")),
        ] {
            assert_eq!(
                state(&pool, operation).await?,
                (expected_state.to_owned(), expected_state.to_owned())
            );
            let job: Option<String> = sqlx::query_scalar(
                "SELECT status FROM job_outbox WHERE lower(payload->>'operationId') = $1::text",
            )
            .bind(operation.to_string())
            .fetch_optional(&pool)
            .await?;
            assert_eq!(job.as_deref(), expected_job);
        }
    }

    let job: Uuid = sqlx::query_scalar(
        "SELECT id FROM job_outbox WHERE lower(payload->>'operationId') = $1::text",
    )
    .bind(cancelled.to_string())
    .fetch_one(&pool)
    .await?;
    let requeued = PostgresJobStore::new(pool.clone())
        .requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &[job], jiff::Timestamp::now())
        .await?;
    assert_eq!(requeued, [job]);
    assert_eq!(state(&pool, cancelled).await?.0, "pending");
    Ok(())
}
