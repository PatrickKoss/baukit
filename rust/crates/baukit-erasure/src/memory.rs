use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_audit::{AuditAction, AuditError, NoAuditEvents};
use baukit_core::clock::{Clock, SystemClock};
use baukit_credential_vault::managed::{
    KeyRotation, ManagedKeyError, MemoryKeyChangeLog, MemoryKeyRingStep, MemoryKeyRingStore,
    ResealBatch, RingKeys, RootKey, SealedRows,
};
use baukit_jobs::{Job, JobLease, JobStatus, JobStore, MemoryJobStore, NewJob, StoreError};
use jiff::Timestamp;
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use crate::hash::{
    ErasureHashKeys, KEY_DOMAIN, KeyedHash, SUBJECT_DOMAIN, active_hash, every_hash, key_lock_id,
    lock_id, on_request, subject_lock_ids,
};
use crate::kernel::{FenceRow, fence_rejects};
use crate::port::{ErasureAudit, ErasureStore, KeyReceipt, SagaStep};
use crate::worker::recoverable_operation_id;
use crate::{ErasureError, ErasureOutcome, ErasureService, ErasureState, IDENTITY_DELETE_JOB_TYPE};

/// The error of a cancelled identity job, as the `erasure_job_cancelled` trigger writes it.
const CANCELLED_JOB_ERROR: &str = "identity deletion job cancelled";

/// The service on the memory store.
pub type MemoryErasureService<D, C = SystemClock> =
    ErasureService<D, NoAuditEvents, MemoryErasureStore<C>>;

/// Stored erasure rows without ids or times, which differ between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErasureSnapshot {
    /// `(subject hash, key version, state)` per operation, sorted.
    pub operations: Vec<(Vec<u8>, i32, ErasureState)>,
    /// `(subject hash, key version)` per fence, sorted.
    pub fences: Vec<(Vec<u8>, i32)>,
}

/// One `erasure_operations` row.
#[derive(Clone, Debug)]
struct Operation {
    id: Uuid,
    subject_hash: Vec<u8>,
    key_hash: Vec<u8>,
    key_version: i32,
    state: ErasureState,
    response: Value,
    completed_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default)]
struct Rows {
    operations: Vec<Operation>,
    fences: BTreeMap<Vec<u8>, Fence>,
}

/// One `erasure_fences` row.
#[derive(Clone, Copy, Debug)]
struct Fence {
    key_version: i32,
    erased_at: Timestamp,
}

#[derive(Clone, Debug)]
enum Write {
    Insert(Operation),
    Fence {
        subject_hash: Vec<u8>,
        replaces: Vec<Vec<u8>>,
        fence: Fence,
    },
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
            Write::Fence {
                subject_hash,
                replaces,
                fence,
            } => {
                self.fences.retain(|hash, _| !replaces.contains(hash));
                self.fences.insert(subject_hash.clone(), *fence);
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

    fn receipt(&self, key_hashes: &[Vec<u8>], subject_hashes: &[Vec<u8>]) -> Option<KeyReceipt> {
        self.operations
            .iter()
            .find(|operation| {
                key_hashes.contains(&operation.key_hash)
                    && subject_hashes.contains(&operation.subject_hash)
            })
            .map(|operation| KeyReceipt {
                response: operation.response.clone(),
            })
    }

    fn fenced(&self, subject_hashes: &[Vec<u8>], authenticated_at: Option<Timestamp>) -> bool {
        let unfinished_operation = self.operations.iter().any(|operation| {
            subject_hashes.contains(&operation.subject_hash)
                && operation.state != ErasureState::Completed
        });
        subject_hashes
            .iter()
            .filter_map(|hash| self.fences.get(hash))
            .any(|fence| {
                let row = FenceRow {
                    erased_at: micros(fence.erased_at),
                    unfinished_operation,
                };
                fence_rejects(Some(row), authenticated_at.map(micros))
            })
    }

    fn by_key_version(&self) -> BTreeMap<i32, u64> {
        let operations = self.operations.iter().map(|row| row.key_version);
        let fences = self.fences.values().map(|row| row.key_version);
        let mut counts = BTreeMap::new();
        for version in operations.chain(fences) {
            *counts.entry(version).or_default() += 1;
        }
        counts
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
type LockTable = HashMap<i64, Arc<tokio::sync::Mutex<()>>>;

/// A memory unit of work: staged writes, the locks it holds, and product writes to run at
/// commit.
pub struct MemoryUnitOfWork {
    writes: Vec<Write>,
    jobs: Vec<JobWrite>,
    on_commit: Vec<Commit>,
    held: BTreeSet<i64>,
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
/// - The hash keys live in a [`MemoryKeyRingStore`], whose foreign key does not know the erasure
///   rows. [`Self::hash_key_rotation`] counts them, so it keeps a key that they name.
/// - Trace steps log their protocol span event only.
/// - Timestamps compare at microseconds, as PostgreSQL stores them.
///
/// Clones share one set of rows, locks and jobs.
#[derive(Clone)]
pub struct MemoryErasureStore<C = SystemClock> {
    rows: Arc<Mutex<Rows>>,
    locks: Arc<Mutex<LockTable>>,
    jobs: MemoryJobStore,
    keys: ErasureHashKeys<MemoryKeyRingStore>,
    clock: C,
}

impl MemoryErasureStore {
    /// An empty store whose identity jobs go to `jobs` and whose ring `keys` holds. A cancelled
    /// identity job in `jobs` ends as failed, as the `erasure_job_cancelled` trigger ends it.
    #[must_use]
    pub fn new(jobs: MemoryJobStore, keys: ErasureHashKeys<MemoryKeyRingStore>) -> Self {
        jobs.fail_cancelled(IDENTITY_DELETE_JOB_TYPE, CANCELLED_JOB_ERROR);
        Self {
            rows: Arc::default(),
            locks: Arc::default(),
            jobs,
            keys,
            clock: SystemClock,
        }
    }
}

impl ErasureHashKeys<MemoryKeyRingStore> {
    /// Keeps the ring in `store`.
    ///
    /// # Errors
    ///
    /// None in practice: the ring has a valid name.
    pub fn in_memory(store: MemoryKeyRingStore, root: RootKey) -> Result<Self, ManagedKeyError> {
        Self::on(store, root)
    }
}

impl<C: Clock> SealedRows<MemoryKeyRingStep> for MemoryErasureStore<C> {
    type Cursor = ();

    const RESEALS: bool = false;

    async fn count_by_version(
        &self,
        _step: &mut MemoryKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        Ok(self.committed().by_key_version())
    }

    async fn reseal(
        &self,
        _step: &mut MemoryKeyRingStep,
        _keys: &RingKeys,
        _after: Option<&()>,
        _limit: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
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

    /// The loop of [`ErasureHashKeys::rotation`] on the rows of this store. Call
    /// [`KeyRotation::start`] before the first erasure.
    ///
    /// # Errors
    ///
    /// The errors of [`KeyRotation::new`].
    pub fn hash_key_rotation(
        &self,
    ) -> Result<KeyRotation<MemoryKeyRingStore, Self, MemoryKeyChangeLog>, ManagedKeyError>
    where
        C: Clone,
    {
        KeyRotation::new(
            self.keys.managed().clone(),
            self.clone(),
            MemoryKeyChangeLog,
            on_request(),
        )
    }

    /// The managed keys of the ring, for example to request a rotation.
    #[must_use]
    pub const fn hash_keys(&self) -> &ErasureHashKeys<MemoryKeyRingStore> {
        &self.keys
    }

    /// The hash of `subject` under every key of the ring, in ascending order of the key version.
    ///
    /// Compare a row with all of them. The result does not say which one is under the active key,
    /// and the last one is not always it, because a rotation adds the next key before that key is
    /// active.
    ///
    /// # Errors
    ///
    /// [`ErasureError::HashKeys`] when the hash keys do not load.
    pub fn subject_hashes(&self, subject: &str) -> Result<Vec<Vec<u8>>, ErasureError> {
        Ok(every_hash(&self.opened_keys()?, SUBJECT_DOMAIN, subject))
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

    /// The stored rows: every operation and every fence, both sorted, in the shape `tests/adapter_vs_fake.rs` reads from PostgreSQL.
    #[must_use]
    pub fn snapshot(&self) -> ErasureSnapshot {
        let rows = self.committed();
        let mut operations: Vec<(Vec<u8>, i32, ErasureState)> = rows
            .operations
            .iter()
            .map(|row| (row.subject_hash.clone(), row.key_version, row.state))
            .collect();
        operations.sort();
        ErasureSnapshot {
            operations,
            fences: rows
                .fences
                .iter()
                .map(|(hash, fence)| (hash.clone(), fence.key_version))
                .collect(),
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

    async fn lock(&self, work: &mut MemoryUnitOfWork, id: i64) {
        if work.held.contains(&id) {
            return;
        }
        let lock = {
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(locks.entry(id).or_default())
        };
        work.guards.push(lock.lock_owned().await);
        work.held.insert(id);
    }

    fn opened_keys(&self) -> Result<RingKeys, ErasureError> {
        Ok(self.keys.managed().lookup_keys_now()?)
    }

    fn receipt(
        &self,
        rows: &Rows,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        let keys = self.opened_keys()?;
        Ok(rows.receipt(
            &every_hash(&keys, KEY_DOMAIN, key),
            &every_hash(&keys, SUBJECT_DOMAIN, subject),
        ))
    }

    fn fenced(
        &self,
        rows: &Rows,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<bool, ErasureError> {
        let keys = self.opened_keys()?;
        Ok(rows.fenced(
            &every_hash(&keys, SUBJECT_DOMAIN, subject),
            authenticated_at,
        ))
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
                    self.jobs
                        .complete_despite_cancellation(&lease, self.clock.now())?;
                }
            }
        }
        drop(work.guards);
        Ok(())
    }

    async fn lock_key(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        key: &str,
    ) -> Result<(), ErasureError> {
        self.lock(work, key_lock_id(subject, key)).await;
        Ok(())
    }

    async fn receipt_for_key(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        self.receipt(&self.view(work), subject, key)
    }

    async fn peek_receipt_for_key(
        &self,
        subject: &str,
        key: &str,
    ) -> Result<Option<KeyReceipt>, ErasureError> {
        self.receipt(&self.committed(), subject, key)
    }

    async fn lock_subjects(
        &self,
        work: &mut MemoryUnitOfWork,
        subjects: &[&str],
    ) -> Result<(), ErasureError> {
        for id in subject_lock_ids(subjects) {
            self.lock(work, id).await;
        }
        Ok(())
    }

    async fn fence_subject(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
    ) -> Result<(), ErasureError> {
        let keys = self.opened_keys()?;
        let KeyedHash { version, bytes } = active_hash(&keys, SUBJECT_DOMAIN, subject)?;
        work.writes.push(Write::Fence {
            subject_hash: bytes,
            replaces: every_hash(&keys, SUBJECT_DOMAIN, subject),
            fence: Fence {
                key_version: version,
                erased_at: self.clock.now(),
            },
        });
        Ok(())
    }

    async fn guard(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        authenticated_at: Option<Timestamp>,
    ) -> Result<(), ErasureError> {
        self.lock(work, lock_id(SUBJECT_DOMAIN, subject)).await;
        if self.fenced(&self.view(work), subject, authenticated_at)? {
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
        self.fenced(&self.committed(), subject, authenticated_at)
    }

    async fn record_operation(
        &self,
        work: &mut MemoryUnitOfWork,
        subject: &str,
        key: &str,
        outcome: &ErasureOutcome,
    ) -> Result<(), ErasureError> {
        let keys = self.opened_keys()?;
        let KeyedHash { version, bytes } = active_hash(&keys, SUBJECT_DOMAIN, subject)?;
        work.writes.push(Write::Insert(Operation {
            id: outcome.operation_id,
            subject_hash: bytes,
            key_hash: active_hash(&keys, KEY_DOMAIN, key)?.bytes,
            key_version: version,
            state: ErasureState::Pending,
            response: serde_json::to_value(outcome)?,
            completed_at: None,
        }));
        self.fence_subject(work, subject).await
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

    async fn status(
        &self,
        subject: &str,
        operation_id: Uuid,
    ) -> Result<Option<ErasureOutcome>, ErasureError> {
        let subject_hashes = self.subject_hashes(subject)?;
        let response = self
            .committed()
            .operations
            .iter()
            .find(|operation| {
                operation.id == operation_id && subject_hashes.contains(&operation.subject_hash)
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
        let now = self.clock.now();
        if !self.jobs.owns_lease_despite_cancellation(lease, now) {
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
