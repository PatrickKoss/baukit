//! The erasure store port: receipts, fences, subject locks and the identity job outbox behind
//! one unit of work.

use std::future::{Future, ready};

use baukit_audit::{AuditAction, AuditError};
use baukit_core::clock::Clock;
use baukit_jobs::{JobLease, NewJob};
use jiff::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::trace::Event;
use crate::{ErasureError, ErasureOutcome};

/// A receipt that a subject stored under an idempotency key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyReceipt {
    /// The stored response, decoded only when the receipt replays.
    pub response: Value,
}

/// One ErasureSaga step for the store's trace. Only this crate creates steps.
#[derive(Clone, Copy, Debug)]
pub struct SagaStep(pub(crate) Event);

/// Durable erasure state that [`crate::ErasureService`] and
/// [`crate::IdentityDeletionHandler`] drive the saga through.
///
/// A unit of work is one transaction: [`Self::begin`] opens it, the calls that take it stage
/// their writes in it, [`Self::commit`] makes them visible together, and dropping it rolls them
/// back. Locks taken in a unit of work hold until it ends.
///
/// No call fails an operation. The store fails a pending operation in the transaction that
/// fails its identity job, whoever fails the job; in PostgreSQL the required
/// `erasure_job_failed` trigger does it.
pub trait ErasureStore: Send + Sync + 'static {
    /// One transaction of the store.
    type UnitOfWork: Send;
    /// The clock completion times, fence times and job schedules come from.
    type Clock: Clock;

    /// The store's clock.
    fn clock(&self) -> &Self::Clock;

    /// Opens a unit of work.
    fn begin(&self) -> impl Future<Output = Result<Self::UnitOfWork, ErasureError>> + Send;

    /// Commits every write staged in `work`.
    fn commit(
        &self,
        work: Self::UnitOfWork,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Fails when `work` can no longer commit what was written in it. The service calls it after
    /// the product and audit calls that received `work`, before the next write of its own. `hook`
    /// names the last of these calls for a log.
    ///
    /// The default accepts every unit of work. A store whose unit of work can end early or hide a
    /// failed statement overrides it.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Database`] when the unit of work has ended or was aborted.
    fn require_open(
        &self,
        _work: &mut Self::UnitOfWork,
        _hook: &'static str,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send {
        ready(Ok(()))
    }

    /// Locks the idempotency `key` of `subject` until `work` ends. Another subject with the same
    /// key does not wait.
    fn lock_key(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// The receipt that `subject` stored under `key`, read in `work`. A key that only other
    /// subjects used has none.
    fn receipt_for_key(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<KeyReceipt>, ErasureError>> + Send;

    /// The receipt that `subject` stored under `key`, read outside any unit of work and without
    /// locks.
    fn peek_receipt_for_key(
        &self,
        subject: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<KeyReceipt>, ErasureError>> + Send;

    /// Locks every one of `subjects` until `work` ends, in the one order that all units of work
    /// share, so two that lock the same subjects never wait for each other. Take all of them in
    /// one call, before any other subject lock of `work`.
    fn lock_subjects(
        &self,
        work: &mut Self::UnitOfWork,
        subjects: &[&str],
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Fences `subject` at the clock's now without an operation. `work` holds its lock from
    /// [`Self::lock_subjects`].
    fn fence_subject(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Locks `subject` until `work` ends and checks the session in the same unit of work.
    ///
    /// # Errors
    ///
    /// [`ErasureError::ProfileErased`] when the fence rejects the session.
    fn guard(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Whether the fence rejects this session, read without a lock.
    fn is_fenced(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> impl Future<Output = Result<bool, ErasureError>> + Send;

    /// Stores the pending operation `outcome` under `key` and fences `subject` at the clock's now.
    fn record_operation(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
        key: &str,
        outcome: &ErasureOutcome,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Completes the operation and returns its receipt. Completing twice keeps the first
    /// receipt.
    ///
    /// # Errors
    ///
    /// [`ErasureError::OperationFailed`] for a failed operation. Requeueing its
    /// failed job returns it to pending first.
    fn complete(
        &self,
        work: &mut Self::UnitOfWork,
        operation_id: Uuid,
    ) -> impl Future<Output = Result<ErasureOutcome, ErasureError>> + Send;

    /// The receipt of `operation_id` when it belongs to `subject`.
    fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> impl Future<Output = Result<Option<ErasureOutcome>, ErasureError>> + Send;

    /// Queues `job` in `work` and returns its id.
    fn enqueue_job(
        &self,
        work: &mut Self::UnitOfWork,
        job: NewJob,
    ) -> impl Future<Output = Result<Uuid, ErasureError>> + Send;

    /// Locks the job row until `work` ends and returns whether it is still pending.
    fn lock_pending_job(
        &self,
        work: &mut Self::UnitOfWork,
        job_id: Uuid,
    ) -> impl Future<Output = Result<bool, ErasureError>> + Send;

    /// Deletes the job row in `work`.
    fn delete_job(
        &self,
        work: &mut Self::UnitOfWork,
        job_id: Uuid,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Makes a still pending job claimable now, in its own unit of work.
    fn release_job(&self, job_id: Uuid) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Completes the leased job in `work`, also when its cancellation is requested, because the
    /// account is gone. Returns false when the lease no longer owns the job.
    fn complete_lease(
        &self,
        work: &mut Self::UnitOfWork,
        lease: &JobLease,
    ) -> impl Future<Output = Result<bool, ErasureError>> + Send;

    /// Readies the trace sink before a step that emits.
    fn prepare_trace(&self) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Emits `step` in `work`, so it commits or rolls back with the step's change.
    fn emit(
        &self,
        work: &mut Self::UnitOfWork,
        subject: &str,
        step: SagaStep,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;

    /// Emits `step` on its own, for a step that committed nothing or committed elsewhere.
    fn emit_now(
        &self,
        subject: &str,
        step: SagaStep,
    ) -> impl Future<Output = Result<(), ErasureError>> + Send;
}

/// Records the `subject_erased` audit entry in the erasure's unit of work `W`.
///
/// Every [`baukit_audit::TransactionalAuditEvents`] records in a [`crate::PgUnitOfWork`].
pub trait ErasureAudit<W>: Send + Sync {
    /// Records `action` in `work`.
    fn record_erased(
        &self,
        work: &mut W,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), AuditError>> + Send;
}
