#![cfg(test)]
//! The operation fails with its job, and an operator requeue reopens both, on both stores.
use crate::postgres_database;

use std::{
    error::Error,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureAudit, ErasureService, ErasureState, ErasureStore, IDENTITY_DELETE_JOB_TYPE,
    IdentityAccountDeleter, IdentityDeletionError, IdentityDeletionHandler, IdentityRetention,
    MemoryErasureStore, MemoryUnitOfWork, PgUnitOfWork, PostgresErasureStore, ProductErasure,
    kernel::deletion_status_outcome,
};
use baukit_jobs::{
    JobCancellation, JobError, JobHandler, JobLease, JobStore, MemoryJobStore, NewJob,
    PostgresJobStore, StoreError,
};
use jiff::{SignedDuration, Timestamp};
use postgres_database::database;
use uuid::Uuid;

pub(crate) type TestError = Box<dyn Error>;

pub(crate) const SUBJECT: &str = "alice";
pub(crate) const PROVIDER: &str = "test";
const KEY: &str = "operator-requeue-key-01";
pub(crate) const MAX_ATTEMPTS: u32 = 2;
pub(crate) const WORKER: &str = "requeue-worker";
pub(crate) const LEASE: Duration = Duration::from_secs(60);

pub(crate) const DELETED: (u16, bool) = (204, false);
const MISSING: (u16, bool) = (404, true);
pub(crate) const UNAVAILABLE: (u16, bool) = (503, false);
const REJECTED: (u16, bool) = (403, false);
const CREDENTIAL_REFUSED: (u16, bool) = (401, false);

/// A provider that gives every deletion the same HTTP status and missing-user body.
pub(crate) struct Provider(Mutex<(u16, bool)>);

impl Provider {
    pub(crate) fn answers(&self, reply: (u16, bool)) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = reply;
    }
}

impl IdentityAccountDeleter for Provider {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        let (status, missing) = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        deletion_status_outcome(status, missing)
    }
}

pub(crate) struct NoProduct;

impl ProductErasure<MemoryUnitOfWork> for NoProduct {
    async fn erase(&self, _: &mut MemoryUnitOfWork, _: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

impl ProductErasure<PgUnitOfWork> for NoProduct {
    async fn erase(&self, _: &mut PgUnitOfWork, _: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

/// The job store of one erasure store, with the operator's requeue.
pub(crate) trait Operator {
    type Jobs: JobStore;

    fn jobs(&self) -> Self::Jobs;

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError>;
}

impl Operator for MemoryErasureStore {
    type Jobs = MemoryJobStore;

    fn jobs(&self) -> MemoryJobStore {
        self.jobs().clone()
    }

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(job_type, ids, now)
    }
}

impl Operator for PostgresErasureStore {
    type Jobs = PostgresJobStore;

    fn jobs(&self) -> PostgresJobStore {
        PostgresJobStore::new(self.pool().clone())
    }

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        self.jobs().requeue_failed_at(job_type, ids, now).await
    }
}

pub(crate) struct Handled {
    pub(crate) lease: JobLease,
    attempt: u32,
    pub(crate) handled: Result<(), JobError>,
}

/// One subject's erasure with its identity job and worker.
pub(crate) struct Erasure<S: Operator> {
    pub(crate) store: S,
    pub(crate) jobs: S::Jobs,
    pub(crate) handler: IdentityDeletionHandler<Arc<Provider>, S>,
    pub(crate) provider: Arc<Provider>,
    pub(crate) operation_id: Uuid,
    pub(crate) job_id: Uuid,
    pub(crate) now: Timestamp,
}

impl<S> Erasure<S>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    /// An erasure whose inline attempt found the provider down.
    pub(crate) async fn pending(store: S) -> Result<Self, TestError> {
        let provider = Arc::new(Provider(Mutex::new(UNAVAILABLE)));
        let service = ErasureService::new(
            store.clone(),
            IdentityRetention::Delete {
                deleter: Arc::clone(&provider),
                provider_id: PROVIDER.into(),
                inline_timeout: Duration::from_secs(5),
                max_attempts: MAX_ATTEMPTS,
            },
        )?;
        let erased = service.erase(SUBJECT, None, KEY, &NoProduct).await?;
        assert_eq!(erased.status, ErasureState::Pending);
        Ok(Self {
            jobs: store.jobs(),
            handler: IdentityDeletionHandler::new(
                store.clone(),
                PROVIDER.into(),
                Arc::clone(&provider),
            ),
            store,
            provider,
            operation_id: erased.operation_id,
            job_id: Uuid::nil(),
            now: Timestamp::now() + SignedDuration::from_hours(1),
        })
    }

    /// An erasure that failed after the provider was down for every attempt.
    async fn failed(store: S) -> Result<Self, TestError> {
        let mut erasure = Self::pending(store).await?;
        erasure.exhaust_attempts().await?;
        Ok(erasure)
    }

    /// Claims the job and runs the handler. The job runner has not recorded a failure yet.
    pub(crate) async fn handle(&mut self) -> Result<Handled, TestError> {
        let types = [IDENTITY_DELETE_JOB_TYPE];
        let claimed = self.jobs.claim(WORKER, &types, self.now, LEASE).await?;
        let job = claimed.ok_or("no identity job to claim")?;
        self.job_id = job.id;
        let lease = JobLease::of(&job, WORKER);
        let cancellation = JobCancellation::detached(lease.clone());
        let handled = self.handler.handle(&job, cancellation).await;
        Ok(Handled {
            lease,
            attempt: job.attempts,
            handled,
        })
    }

    /// One worker attempt, recorded the way the job runner does. Returns the attempt number and
    /// whether it succeeded.
    pub(crate) async fn attempt(&mut self) -> Result<(u32, bool), TestError> {
        let Handled {
            lease,
            attempt,
            handled,
        } = self.handle().await?;
        let Err(error) = handled else {
            return Ok((attempt, true));
        };
        self.jobs
            .record_failure(&lease, error.is_retryable(), self.now, "failed", self.now)
            .await?;
        Ok((attempt, false))
    }

    async fn exhaust_attempts(&mut self) -> Result<(), TestError> {
        for attempt in 1..=MAX_ATTEMPTS {
            assert_eq!(self.attempt().await?, (attempt, false));
        }
        self.assert_state(ErasureState::Failed, false).await
    }

    pub(crate) async fn requeue(&self) -> Result<(), TestError> {
        let requeued = self
            .store
            .requeue(IDENTITY_DELETE_JOB_TYPE, &[self.job_id], self.now)
            .await?;
        assert_eq!(requeued, [self.job_id]);
        self.assert_state(ErasureState::Pending, false).await
    }

    /// The stored receipt, and whether a session that logged in after the fence is admitted.
    pub(crate) async fn assert_state(
        &self,
        state: ErasureState,
        admitted: bool,
    ) -> Result<(), TestError> {
        let receipt = self.store.status(SUBJECT, self.operation_id).await?;
        let receipt = receipt.ok_or("the operation is gone")?;
        assert_eq!(receipt.status, state);
        assert_eq!(
            receipt.completed_at.is_some(),
            state == ErasureState::Completed
        );
        let later_login = Timestamp::now() + SignedDuration::from_hours(1);
        let fenced = self.store.is_fenced(SUBJECT, Some(later_login)).await?;
        assert_eq!(!fenced, admitted, "a later login with a {state:?} erasure");
        assert!(self.store.is_fenced(SUBJECT, None).await?);
        Ok(())
    }
}

async fn assert_requeue_completes<S>(store: S, reply: (u16, bool)) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut failed = Erasure::failed(store).await?;
    failed.provider.answers(reply);
    failed.requeue().await?;
    assert_eq!(failed.attempt().await?, (1, true));
    failed.assert_state(ErasureState::Completed, true).await
}

async fn assert_requeue_can_fail_again<S>(store: S) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut failed = Erasure::failed(store).await?;
    failed.requeue().await?;
    failed.exhaust_attempts().await?;
    failed.provider.answers(DELETED);
    failed.requeue().await?;
    assert_eq!(failed.attempt().await?, (1, true));
    failed.assert_state(ErasureState::Completed, true).await
}

pub(crate) async fn memory() -> Result<MemoryErasureStore, TestError> {
    Ok(baukit_erasure::test_support::started_memory_store(MemoryJobStore::new()).await?)
}

#[tokio::test]
async fn memory_requeue_after_exhausted_attempts_completes_the_erasure() -> Result<(), TestError> {
    assert_requeue_completes(memory().await?, DELETED).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_requeue_after_exhausted_attempts_completes_the_erasure() -> Result<(), TestError>
{
    let (_container, _pool, store) = database().await?;
    assert_requeue_completes(store, DELETED).await
}

#[tokio::test]
async fn memory_requeue_completes_when_the_account_is_already_gone() -> Result<(), TestError> {
    assert_requeue_completes(memory().await?, MISSING).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_requeue_completes_when_the_account_is_already_gone() -> Result<(), TestError> {
    let (_container, _pool, store) = database().await?;
    assert_requeue_completes(store, MISSING).await
}

#[tokio::test]
async fn memory_requeued_job_that_fails_again_fails_the_operation_again() -> Result<(), TestError> {
    assert_requeue_can_fail_again(memory().await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_requeued_job_that_fails_again_fails_the_operation_again() -> Result<(), TestError>
{
    let (_container, _pool, store) = database().await?;
    assert_requeue_can_fail_again(store).await
}

/// A worker that dies on its last attempt never reports, so the next claim's sweep fails the job.
async fn assert_swept_job_fails_its_operation<S>(store: S) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut failed = Erasure::failed(store).await?;
    failed.requeue().await?;
    let types = [IDENTITY_DELETE_JOB_TYPE];
    for attempt in 1..=MAX_ATTEMPTS {
        let claimed = failed
            .jobs
            .claim(WORKER, &types, failed.now, LEASE)
            .await?
            .ok_or("no identity job to claim")?;
        assert_eq!(claimed.attempts, attempt);
        failed.now += LEASE;
    }
    let swept = failed.jobs.claim(WORKER, &types, failed.now, LEASE).await?;
    assert!(swept.is_none(), "{swept:?}");
    failed.assert_state(ErasureState::Failed, false).await
}

#[tokio::test]
async fn memory_sweep_of_an_exhausted_job_fails_the_operation() -> Result<(), TestError> {
    assert_swept_job_fails_its_operation(memory().await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_sweep_of_an_exhausted_job_fails_the_operation() -> Result<(), TestError> {
    let (_container, _pool, store) = database().await?;
    assert_swept_job_fails_its_operation(store).await
}

async fn assert_final_failures_fail_the_operation<S>(
    for_rejection: S,
    for_payload: S,
) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut rejected = Erasure::pending(for_rejection).await?;
    rejected.provider.answers(REJECTED);
    assert_eq!(rejected.attempt().await?, (1, false));
    rejected.assert_state(ErasureState::Failed, false).await?;

    let mut invalid = Erasure::pending(for_payload).await?;
    invalid.provider.answers(DELETED);
    invalid.handler = IdentityDeletionHandler::new(
        invalid.store.clone(),
        "another-provider".into(),
        Arc::clone(&invalid.provider),
    );
    assert_eq!(invalid.attempt().await?, (1, false));
    invalid.assert_state(ErasureState::Failed, false).await
}

#[tokio::test]
async fn memory_rejected_deletion_or_payload_fails_the_operation() -> Result<(), TestError> {
    assert_final_failures_fail_the_operation(memory().await?, memory().await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_rejected_deletion_or_payload_fails_the_operation() -> Result<(), TestError> {
    let (_first, _pool, rejected) = database().await?;
    let (_second, _pool, invalid) = database().await?;
    assert_final_failures_fail_the_operation(rejected, invalid).await
}

/// The provider refuses the deletion credential during a rotation, then accepts it again.
async fn assert_refused_credential_completes_later<S>(store: S) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut erasure = Erasure::pending(store).await?;
    erasure.provider.answers(CREDENTIAL_REFUSED);
    assert_eq!(erasure.attempt().await?, (1, false));
    erasure.assert_state(ErasureState::Pending, false).await?;
    erasure.provider.answers(DELETED);
    assert_eq!(erasure.attempt().await?, (2, true));
    erasure.assert_state(ErasureState::Completed, true).await
}

#[tokio::test]
async fn memory_refused_credential_leaves_the_erasure_to_a_later_attempt() -> Result<(), TestError>
{
    assert_refused_credential_completes_later(memory().await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_refused_credential_leaves_the_erasure_to_a_later_attempt() -> Result<(), TestError>
{
    let (_container, _pool, store) = database().await?;
    assert_refused_credential_completes_later(store).await
}

/// The worker dies between the provider's rejection and the job failure, so the job still has
/// an attempt once its lease expires.
async fn assert_crash_before_the_job_fails_is_retried<S>(store: S) -> Result<(), TestError>
where
    S: ErasureStore + Operator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    NoProduct: ProductErasure<S::UnitOfWork>,
{
    let mut erasure = Erasure::pending(store).await?;
    erasure.provider.answers(REJECTED);
    let handled = erasure.handle().await?.handled;
    assert!(handled.is_err_and(|error| !error.is_retryable()));
    erasure.now += LEASE;
    erasure.provider.answers(DELETED);
    assert_eq!(erasure.attempt().await?, (2, true));
    erasure.assert_state(ErasureState::Completed, true).await
}

#[tokio::test]
async fn memory_crash_before_the_job_fails_leaves_the_erasure_to_the_next_attempt()
-> Result<(), TestError> {
    assert_crash_before_the_job_fails_is_retried(memory().await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_crash_before_the_job_fails_leaves_the_erasure_to_the_next_attempt()
-> Result<(), TestError> {
    let (_container, _pool, store) = database().await?;
    assert_crash_before_the_job_fails_is_retried(store).await
}

pub(crate) async fn insert_operation(
    pool: &sqlx::PgPool,
    state: &str,
    job_status: &str,
) -> Result<Uuid, TestError> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO erasure_operations (id, subject_hash, key_hash, ring, key_version, state, response, completed_at) \
         VALUES ($1, $2, $2, 'erasure_hashes', 1, $3, jsonb_build_object('status', $3::text, 'operationId', $1::uuid), \
                 CASE WHEN $3::text = 'completed' THEN now() END)",
    )
    .bind(id)
    .bind(id.as_bytes().repeat(2))
    .bind(state)
    .execute(pool)
    .await?;
    let payload = serde_json::json!({ "operationId": id.to_string().to_uppercase() });
    let job = PostgresJobStore::new(pool.clone())
        .enqueue(NewJob::new(IDENTITY_DELETE_JOB_TYPE, payload, MAX_ATTEMPTS))
        .await?;
    sqlx::query(
        "UPDATE job_outbox SET status = $2, \
            failure_reason = CASE WHEN $2::text = 'failed' THEN 'permanent' END, \
            locked_by = CASE WHEN $2::text = 'running' THEN 'worker' END, \
            locked_until = CASE WHEN $2::text = 'running' THEN now() + interval '1 hour' END \
         WHERE id = $1",
    )
    .bind(job.job.id)
    .bind(job_status)
    .execute(pool)
    .await?;
    Ok(id)
}

pub(crate) async fn state(pool: &sqlx::PgPool, id: Uuid) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as("SELECT state, response->>'status' FROM erasure_operations WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
}

pub(crate) fn both(state: &str) -> (String, String) {
    (state.into(), state.into())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn migration_reopens_only_failed_operations_that_a_job_will_retry() -> Result<(), TestError> {
    let (_container, pool, _store) = database().await?;
    let mut operations = Vec::new();
    for (stored, job, expected) in [
        ("failed", "pending", "pending"),
        ("failed", "running", "pending"),
        ("failed", "failed", "failed"),
        ("completed", "pending", "completed"),
    ] {
        operations.push((insert_operation(&pool, stored, job).await?, expected));
    }
    let malformed = serde_json::json!({ "operationId": "not-a-uuid" });
    PostgresJobStore::new(pool.clone())
        .enqueue(NewJob::new(IDENTITY_DELETE_JOB_TYPE, malformed, 1))
        .await?;
    sqlx::raw_sql(baukit_erasure::POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    for (id, expected) in operations {
        assert_eq!(state(&pool, id).await?, both(expected));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn trigger_reopens_only_failed_operations_of_requeued_jobs() -> Result<(), TestError> {
    let (_container, pool, _store) = database().await?;
    let requeued = insert_operation(&pool, "failed", "failed").await?;
    let completed = insert_operation(&pool, "completed", "failed").await?;
    let retried = insert_operation(&pool, "failed", "running").await?;
    sqlx::query(
        "UPDATE job_outbox SET status = 'pending', failure_reason = NULL, \
            locked_by = NULL, locked_until = NULL",
    )
    .execute(&pool)
    .await?;
    assert_eq!(state(&pool, requeued).await?, both("pending"));
    assert_eq!(state(&pool, completed).await?, both("completed"));
    assert_eq!(state(&pool, retried).await?, both("failed"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn job_trigger_migration_brings_back_a_dropped_trigger() -> Result<(), TestError> {
    let (_container, pool, _store) = database().await?;
    sqlx::raw_sql(
        "DROP TRIGGER erasure_job_failed ON job_outbox; DROP FUNCTION erasure_job_failed()",
    )
    .execute(&pool)
    .await?;
    for migration in [
        baukit_erasure::POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL,
        baukit_erasure::POSTGRES_JOB_TRIGGER_MIGRATION_SQL,
        baukit_erasure::POSTGRES_JOB_TRIGGER_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let operation = insert_operation(&pool, "pending", "running").await?;
    sqlx::query(
        "UPDATE job_outbox SET status = 'failed', failure_reason = 'permanent', \
            locked_by = NULL, locked_until = NULL",
    )
    .execute(&pool)
    .await?;
    assert_eq!(state(&pool, operation).await?, both("failed"));
    Ok(())
}
