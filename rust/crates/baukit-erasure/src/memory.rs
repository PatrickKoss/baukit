use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_audit::{AuditAction, AuditError, NoAuditEvents};
use baukit_config::Secret;
use baukit_core::clock::{Clock, SystemClock};
use baukit_jobs::{Job, JobLease, JobStatus, JobStore, MemoryJobStore, NewJob, StoreError};
use jiff::Timestamp;
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use crate::hash::{KEY_DOMAIN, KeyRing, SUBJECT_DOMAIN};
use crate::kernel::{FenceRow, fence_rejects};
use crate::port::{ErasureAudit, ErasureStore, KeyReceipt, SagaStep};
use crate::worker::recoverable_operation_id;
use crate::{ErasureError, ErasureOutcome, ErasureService, ErasureState, IDENTITY_DELETE_JOB_TYPE};

/// The service on the memory store.
pub type MemoryErasureService<D, C = SystemClock> =
    ErasureService<D, NoAuditEvents, MemoryErasureStore<C>>;

/// Stored erasure rows without ids or times, which differ between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErasureSnapshot {
    /// `(subject hash, state)` per operation, sorted.
    pub operations: Vec<(Vec<u8>, ErasureState)>,
    /// Fenced subject hashes, sorted.
    pub fences: Vec<Vec<u8>>,
}

/// One `erasure_operations` row.
#[derive(Clone, Debug)]
struct Operation {
    id: Uuid,
    subject_hash: Vec<u8>,
    key_hash: Vec<u8>,
    state: ErasureState,
    response: Value,
    completed_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default)]
struct Rows {
    operations: Vec<Operation>,
    fences: BTreeMap<Vec<u8>, Timestamp>,
}

#[derive(Clone, Debug)]
enum Write {
    Insert(Operation),
    Fence(Vec<u8>, Timestamp),
    Complete {
        id: Uuid,
        at: Timestamp,
        response: Value,
    },
}

impl Rows {
    fn apply(&mut self, write: &Write) {
        match write {
            Write::Insert(operation) => self.operations.push(operation.clone()),
            Write::Fence(subject_hash, at) => {
                self.fences.insert(subject_hash.clone(), *at);
            }
            Write::Complete { id, at, response } => {
                if let Some(operation) = self.operations.iter_mut().find(|operation| {
                    operation.id == *id && operation.state != ErasureState::Failed
                }) {
                    if operation.state != ErasureState::Completed {
                        operation.response = response.clone();
                    }
                    operation.state = ErasureState::Completed;
                    operation.completed_at = operation.completed_at.or(Some(*at));
                }
            }
        }
    }

    fn fail(&mut self, id: Uuid) -> bool {
        self.change(
            id,
            ErasureState::Pending,
            ErasureState::Failed,
            serde_json::json!({"status": "failed", "operationId": id}),
        )
    }

    fn reopen(&mut self, id: Uuid) -> bool {
        self.change(
            id,
            ErasureState::Failed,
            ErasureState::Pending,
            serde_json::json!({"status": "pending", "operationId": id}),
        )
    }

    fn change(&mut self, id: Uuid, from: ErasureState, to: ErasureState, response: Value) -> bool {
        let operation = self
            .operations
            .iter_mut()
            .find(|operation| operation.id == id && operation.state == from);
        let Some(operation) = operation else {
            return false;
        };
        operation.state = to;
        operation.response = response;
        true
    }

    fn receipt(&self, key_hash: &[u8], subject_hash: &[u8]) -> Option<KeyReceipt> {
        self.operations
            .iter()
            .find(|operation| operation.key_hash == key_hash)
            .map(|operation| KeyReceipt {
                same_subject: operation.subject_hash == subject_hash,
                response: operation.response.clone(),
            })
    }

    fn fenced(&self, subject_hash: &[u8], authenticated_at: Option<Timestamp>) -> bool {
        let fence = self.fences.get(subject_hash).map(|erased_at| FenceRow {
            erased_at: micros(*erased_at),
            unfinished_operation: self.operations.iter().any(|operation| {
                operation.subject_hash == subject_hash && operation.state != ErasureState::Completed
            }),
        });
        fence_rejects(fence, authenticated_at.map(micros))
    }
}

/// The operation of an identity deletion job, as the `erasure_job_failed` trigger reads it.
fn identity_operation(job: &Job) -> Option<Uuid> {
    (job.job_type == IDENTITY_DELETE_JOB_TYPE)
        .then(|| recoverable_operation_id(&job.payload))
        .flatten()
}

fn micros(at: Timestamp) -> i64 {
    at.as_microsecond()
}

enum JobWrite {
    Enqueue(NewJob),
    Delete(Uuid),
    Complete(JobLease),
}

type Commit = Box<dyn FnOnce() + Send>;
type LockTable = HashMap<Vec<u8>, Arc<tokio::sync::Mutex<()>>>;

/// A memory unit of work: staged writes, the locks it holds, and product writes to run at
/// commit.
pub struct MemoryUnitOfWork {
    writes: Vec<Write>,
    jobs: Vec<JobWrite>,
    on_commit: Vec<Commit>,
    held: BTreeSet<Vec<u8>>,
    guards: Vec<OwnedMutexGuard<()>>,
}

impl MemoryUnitOfWork {
    /// Runs `write` when the unit of work commits and drops it on rollback, so a product's
    /// own memory rows change with the erasure.
    pub fn on_commit(&mut self, write: impl FnOnce() + Send + 'static) {
        self.on_commit.push(Box::new(write));
    }
}

impl ErasureAudit<MemoryUnitOfWork> for NoAuditEvents {
    async fn record_erased(
        &self,
        _work: &mut MemoryUnitOfWork,
        _action: AuditAction<'_>,
        _at: Timestamp,
    ) -> Result<(), AuditError> {
        Ok(())
    }
}

/// [`ErasureStore`] held in memory with the transitions of [`crate::PostgresErasureStore`],
/// behind the `test-support` feature.
///
/// `tests/adapter_vs_fake.rs` runs generated command streams against both stores and requires
/// equal outcomes and equal stored state. Where the fake cannot match PostgreSQL:
///
/// - A unit of work stages its writes and replays them onto the committed rows at commit.
///   Reads in a unit of work see the committed rows with its own writes applied.
/// - The identity jobs live in a [`MemoryJobStore`]. Its rows change at commit, after the
///   erasure rows, and a worker's claim does not wait for a unit of work that locked the job.
/// - The `erasure_job_failed` trigger has two twins. Every call on this store first fails the
///   pending operations whose identity job failed, for example when a claim swept an expired
///   final lease. [`Self::requeue_failed_at`] requeues a job and reopens its operation in one
///   step; a requeue on the [`MemoryJobStore`] itself leaves the operation failed.
/// - One hash key, no rotation. Trace steps log their protocol span event only.
/// - Timestamps compare at microseconds, as PostgreSQL stores them.
///
/// Clones share one set of rows, locks and jobs.
#[derive(Clone)]
pub struct MemoryErasureStore<C = SystemClock> {
    rows: Arc<Mutex<Rows>>,
    locks: Arc<Mutex<LockTable>>,
    jobs: MemoryJobStore,
    keys: KeyRing,
    clock: C,
}

impl MemoryErasureStore {
    /// An empty store whose identity jobs go to `jobs`.
    ///
    /// # Errors
    ///
    /// [`ErasureError::Configuration`] when `hash_key` is shorter than 32 bytes.
    pub fn new(jobs: MemoryJobStore, hash_key: Secret<String>) -> Result<Self, ErasureError> {
        Ok(Self {
            rows: Arc::default(),
            locks: Arc::default(),
            jobs,
            keys: KeyRing::new(hash_key, Vec::new())?,
            clock: SystemClock,
        })
    }
}

impl<C: Clock> MemoryErasureStore<C> {
    /// Reads completion times, fence times and job schedules from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> MemoryErasureStore<D> {
        MemoryErasureStore {
            rows: self.rows,
            locks: self.locks,
            jobs: self.jobs,
            keys: self.keys,
            clock,
        }
    }

    /// The job store the identity jobs go to.
    pub const fn jobs(&self) -> &MemoryJobStore {
        &self.jobs
    }

    /// Requeues failed jobs like [`MemoryJobStore::requeue_failed_at`] and returns the failed
    /// operations of requeued identity jobs to pending in the same step, as
    /// [`baukit_jobs::PostgresJobStore::requeue_failed_at`] and the `erasure_job_failed`
    /// trigger do.
    ///
    /// # Errors
    ///
    /// The errors of [`MemoryJobStore::requeue_failed_at`].
    pub fn requeue_failed_at(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        let mut rows = self.committed();
        let requeued = self.jobs.requeue_failed_at(job_type, ids, now)?;
        for job in self.jobs.jobs() {
            if requeued.contains(&job.id)
                && let Some(operation_id) = identity_operation(&job)
            {
                rows.reopen(operation_id);
            }
        }
        Ok(requeued)
    }

    /// The stored rows: every operation as `(subject hash, state)` and every fenced subject
    /// hash, both sorted, in the shape `tests/adapter_vs_fake.rs` reads from PostgreSQL.
    #[must_use]
    pub fn snapshot(&self) -> ErasureSnapshot {
        let rows = self.committed();
        let mut operations: Vec<(Vec<u8>, ErasureState)> = rows
            .operations
            .iter()
            .map(|operation| (operation.subject_hash.clone(), operation.state))
            .collect();
        operations.sort();
        ErasureSnapshot {
            operations,
            fences: rows.fences.keys().cloned().collect(),
        }
    }

    fn committed(&self) -> MutexGuard<'_, Rows> {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        for job in self.jobs.jobs() {
            if job.status == JobStatus::Failed
                && let Some(operation_id) = identity_operation(&job)
            {
                rows.fail(operation_id);
            }
        }
        rows
    }

    fn view(&self, work: &MemoryUnitOfWork) -> Rows {
        let mut rows = self.committed().clone();
        for write in &work.writes {
            rows.apply(write);
        }
        rows
    }

    async fn lock(&self, work: &mut MemoryUnitOfWork, hash: Vec<u8>) {
        if work.held.contains(&hash) {
            return;
        }
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(locks.entry(hash.clone()).or_default())
        };
        work.guards.push(lock.lock_owned().await);
        work.held.insert(hash);
    }

    fn subject_hash(&self, subject: &str) -> Vec<u8> {
        self.keys.hash(SUBJECT_DOMAIN, subject)
    }

    fn receipt(&self, rows: &Rows, subject: &str, key: &str) -> Option<KeyReceipt> {
        rows.receipt(
            &self.keys.hash(KEY_DOMAIN, key),
            &self.subject_hash(subject),
        )
    }
}

impl<C: Clock> ErasureStore for MemoryErasureStore<C> {
    type UnitOfWork = MemoryUnitOfWork;
    type Clock = C;

    fn clock(&self) -> &C {
        &self.clock
    }

    async fn begin(&self) -> Result<MemoryUnitOfWork, ErasureError> {
        Ok(MemoryUnitOfWork {
            writes: Vec::new(),
            jobs: Vec::new(),
            on_commit: Vec::new(),
            held: BTreeSet::new(),
            guards: Vec::new(),
        })
    }

    async fn commit(&self, work: MemoryUnitOfWork) -> Result<(), ErasureError> {
        {
            let mut rows = self.committed();
            for write in &work.writes {
                rows.apply(write);
            }
        }
        for write in work.on_commit {
            write();
        }
        for job in work.jobs {
            match job {
                JobWrite::Enqueue(job) => {
                    self.jobs.enqueue(job).await?;
                }
                JobWrite::Delete(job_id) => {
                    self.jobs.delete(job_id);
                }
                JobWrite::Complete(lease) => {
                    self.jobs.complete(&lease, self.clock.now()).await?;
                }
            }
        }
        drop(work.guards);
        Ok(())
    }

    async fn lock_key(&self, work: &mut MemoryUnitOfWork, key: &str) -> Result<(), ErasureError> {
        self.lock(work, self.keys.hash(KEY_DOMAIN, key)).await;
        Ok(())
    }

    async fn receipt_for_key(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        Ok(self.receipt(&self.view(work), subject, key))
    }

    async fn peek_receipt_for_key(
        &self,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        Ok(self.receipt(&self.committed(), subject, key))
    }

    async fn guard(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        let subject_hash = self.subject_hash(subject);
        self.lock(work, subject_hash.clone()).await;
        if self.view(work).fenced(&subject_hash, authenticated_at) {
            Err(ErasureError::ProfileErased)
        } else {
            Ok(())
        }
    }

    async fn is_fenced(
        &self,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        Ok(self
            .committed()
            .fenced(&self.subject_hash(subject), authenticated_at))
    }

    async fn record_operation(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        key: &str,
        outcome: &ErasureOutcome,
    ) -> Result<(), ErasureError> {
        let subject_hash = self.subject_hash(subject);
        let insert = Write::Insert(Operation {
            id: outcome.operation_id,
            subject_hash: subject_hash.clone(),
            key_hash: self.keys.hash(KEY_DOMAIN, key),
            state: ErasureState::Pending,
            response: serde_json::to_value(outcome)?,
            completed_at: None,
        });
        work.writes.push(insert);
        work.writes
            .push(Write::Fence(subject_hash, self.clock.now()));
        Ok(())
    }

    async fn complete(
        &self,
        work: &mut MemoryUnitOfWork,
        operation_id: Uuid,
    ) -> Result<ErasureOutcome, ErasureError> {
        let state = self
            .view(work)
            .operations
            .iter()
            .find(|operation| operation.id == operation_id)
            .map(|operation| operation.state);
        match state {
            None => return Err(ErasureError::Database(sqlx::Error::RowNotFound)),
            Some(ErasureState::Failed) => return Err(ErasureError::OperationFailed),
            Some(_) => {}
        }
        let at = self.clock.now();
        let outcome = ErasureOutcome {
            status: ErasureState::Completed,
            operation_id,
            completed_at: Some(at),
        };
        work.writes.push(Write::Complete {
            id: operation_id,
            at,
            response: serde_json::to_value(&outcome)?,
        });
        let completed = self
            .view(work)
            .operations
            .iter()
            .find(|operation| operation.id == operation_id)
            .map(|operation| operation.response.clone())
            .ok_or(ErasureError::Database(sqlx::Error::RowNotFound))?;
        Ok(serde_json::from_value(completed)?)
    }

    async fn fail(&self, operation_id: Uuid) -> Result<bool, ErasureError> {
        Ok(self.committed().fail(operation_id))
    }

    async fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<Option<ErasureOutcome>, ErasureError> {
        let subject_hash = self.subject_hash(subject);
        let response = self
            .committed()
            .operations
            .iter()
            .find(|operation| {
                operation.id == operation_id && operation.subject_hash == subject_hash
            })
            .map(|operation| operation.response.clone());
        Ok(response.map(serde_json::from_value).transpose()?)
    }

    async fn enqueue_job(
        &self,
        work: &mut MemoryUnitOfWork,
        job: NewJob,
    ) -> Result<Uuid, ErasureError> {
        let job_id = job.id;
        work.jobs.push(JobWrite::Enqueue(job));
        Ok(job_id)
    }

    async fn lock_pending_job(
        &self,
        _work: &mut MemoryUnitOfWork,
        job_id: Uuid,
    ) -> Result<bool, ErasureError> {
        Ok(self
            .jobs
            .jobs()
            .iter()
            .any(|job| job.id == job_id && job.status == JobStatus::Pending))
    }

    async fn delete_job(
        &self,
        work: &mut MemoryUnitOfWork,
        job_id: Uuid,
    ) -> Result<(), ErasureError> {
        work.jobs.push(JobWrite::Delete(job_id));
        Ok(())
    }

    async fn release_job(&self, job_id: Uuid) -> Result<(), ErasureError> {
        self.jobs.release_pending(job_id, self.clock.now());
        Ok(())
    }

    async fn complete_lease(
        &self,
        work: &mut MemoryUnitOfWork,
        lease: &JobLease,
    ) -> Result<bool, ErasureError> {
        if !self.jobs.owns_lease(lease, self.clock.now()) {
            return Ok(false);
        }
        work.jobs.push(JobWrite::Complete(lease.clone()));
        Ok(true)
    }

    async fn prepare_trace(&self) -> Result<(), ErasureError> {
        Ok(())
    }

    async fn emit(
        &self,
        _work: &mut MemoryUnitOfWork,
        _subject: &str,
        step: SagaStep,
    ) -> Result<(), ErasureError> {
        crate::trace::protocol(step.0);
        Ok(())
    }

    async fn emit_now(&self, _subject: &str, step: SagaStep) -> Result<(), ErasureError> {
        crate::trace::protocol(step.0);
        Ok(())
    }
}
