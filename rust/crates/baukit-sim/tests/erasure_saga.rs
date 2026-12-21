//! ErasureSaga simulation on the production code: `ErasureService` and `IdentityDeletionHandler`
//! on `MemoryErasureStore` and `MemoryJobStore`, with time from `SimClock`. Two erase requests, a
//! user who logs in and writes, three identity workers and an operator who requeues a failed
//! identity job or cancels an active one take steps in a seeded order. They
//! crash at every stop, requests replay used keys and race each other, the identity provider
//! fails, and the clock jumps past leases and timeouts.
//!
//! [`Scope::Model`] keeps to steps `models/ErasureSaga/ErasureSaga.tla` has, and its traces are
//! checked against the model. [`Scope::Beyond`] adds what the model has no step for, or what would
//! change the golden seeds: a cancelled identity job, a second erasure after the account is onboarded again, a crash between a
//! permanent rejection and the job's failure, answers lost after the provider deleted the account,
//! deferred attempts, and a worker that does not notice its lost lease.
//! `support/erasure_saga/ledger.rs` holds the invariants.

use crate::erasure_saga_support as support;

use std::{collections::BTreeSet, time::Duration};

use baukit_core::clock::Clock as _;
use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureState, ErasureStore as _, IDENTITY_DELETE_JOB_TYPE,
    kernel::{DeletionAnswer, deletion_answer},
};
use baukit_jobs::{
    Job, JobError, JobLease, JobStatus, JobStore as _, MemoryJobStore, ReleaseReason,
};
use baukit_sim::{
    SimConfig, SimContext, SimError, SimFailure, Simulation, Violation, ensure, run_env_seeds,
    run_seed,
};
use baukit_trace::TraceRecord;
use jiff::{SignedDuration, Timestamp};
use support::{
    coverage::{BEYOND_REACHES, Coverage, JOB_ALONE_REACHES, MODEL_REACHES, Reached},
    failed,
    ledger::{Ledger, Operation},
    operation_id,
    processes::{
        Attempt, Erase, EraseStage, GuardedWrite, ProductDelete, Reply, Rows, SUBJECT, Shared,
        Store, WriteGuard, store,
    },
    put,
    scope::{Planted, Scope, config, untraced},
    take,
};

const MODEL: &str = "ErasureSaga";
const LEASE: Duration = Duration::from_secs(30);
const LOGIN_TICK: Duration = Duration::from_millis(1);
const ERASERS: usize = 2;
const USER: usize = ERASERS;
const FIRST_SLOT: usize = USER + 1;
const SLOTS: [&str; 3] = ["w1", "w2", "w3"];
const OPERATOR: usize = FIRST_SLOT + SLOTS.len();
const MAX_LOGINS: u32 = 6;
const LOGIN_PERCENT: u64 = 30;
const REPLAY_PERCENT: u64 = 50;
const PRESENT_PERCENT: u64 = 55;
const BARE_NOT_FOUND_PERCENT: u64 = 15;
const DOWN_PERCENT: u64 = 10;
const STALL_PERCENT: u64 = 25;
const UNNOTICED_PERCENT: u64 = 40;
const UNSETTLED_PERCENT: u64 = 40;
const LOST_ANSWER_PERCENT: u64 = 50;
const REQUEUE_PERCENT: u64 = 50;
const CANCEL_PERCENT: u64 = 20;
const FOLLOW_UP_PERCENT: u64 = 50;
const DEFAULT_SEEDS: u64 = 200;

/// The user's session. Every login is one tick of the model's clock, and its number tags the rows
/// the session writes.
#[derive(Debug)]
struct Session {
    tag: i64,
    authenticated_at: Timestamp,
    logins: u32,
}

/// A worker slot: the handler runs, or it returned and the runner has not recorded the result.
enum Slot {
    Running(Attempt),
    Unsettled(JobLease, JobError),
}

struct ErasureSagaSim {
    scope: Scope,
    planted: Option<Planted>,
    coverage: Coverage,
    store: Store,
    rows: Rows,
    ledger: Ledger,
    account_exists: bool,
    provider_repaired: bool,
    session: Session,
    next_key: usize,
    crashed: bool,
    erasers: [Option<Erase>; ERASERS],
    write: Option<GuardedWrite>,
    slots: [Option<Slot>; SLOTS.len()],
}

impl ErasureSagaSim {
    fn new(
        context: &SimContext,
        scope: Scope,
        planted: Option<Planted>,
        coverage: &Coverage,
    ) -> Result<Self, ErasureError> {
        let store = store(MemoryJobStore::new(), context.clock())?;
        let first_row: BTreeSet<i64> = [0].into_iter().collect();
        Ok(Self {
            scope,
            planted,
            coverage: coverage.clone(),
            store,
            rows: Shared::new(first_row.clone()),
            ledger: Ledger::with_rows(first_row),
            account_exists: true,
            provider_repaired: false,
            session: Session {
                tag: 0,
                authenticated_at: context.clock().now(),
                logins: 0,
            },
            next_key: 0,
            crashed: false,
            erasers: [None, None],
            write: None,
            slots: [None, None, None],
        })
    }

    fn reached(&self, event: Reached) {
        *self.coverage.lock().entry(event).or_default() += 1;
    }

    fn beyond(&self, percent: u64, context: &mut SimContext) -> bool {
        self.scope != Scope::Model && context.chance(percent)
    }

    fn jobs(&self) -> &MemoryJobStore {
        self.store.jobs()
    }

    fn job(&self, operation: &Operation) -> Option<Job> {
        self.jobs()
            .jobs()
            .into_iter()
            .find(|job| job.id == operation.job)
    }

    fn row_tags(&self) -> Vec<i64> {
        self.rows.lock().iter().copied().collect()
    }

    async fn state(&self, operation: &Operation) -> Result<ErasureState, Violation> {
        self.store
            .status(SUBJECT, operation.id)
            .await
            .map_err(|error| failed("status", &error))?
            .map(|outcome| outcome.status)
            .ok_or_else(|| Violation::new("a committed operation is gone"))
    }

    /// Adds `op` and `job` of the latest operation, as the model names them.
    async fn with_saga(&self, record: TraceRecord) -> Result<TraceRecord, Violation> {
        let Some(operation) = self.ledger.latest() else {
            return Ok(record.state("op", "none").state("job", "none"));
        };
        let op = match self.state(operation).await? {
            ErasureState::Pending => "pending",
            ErasureState::Completed => "completed",
            ErasureState::Failed => "failed",
        };
        let job = match self.job(operation).map(|job| job.status) {
            None | Some(JobStatus::Succeeded | JobStatus::Cancelled) => "done",
            Some(JobStatus::Pending) => "pending",
            Some(JobStatus::Running) => "running",
            Some(JobStatus::Failed) => "failed",
        };
        Ok(record.state("op", op).state("job", job))
    }

    async fn answered(
        &self,
        node: &str,
        event: &str,
        answer: DeletionAnswer,
    ) -> Result<TraceRecord, Violation> {
        let account = if self.account_exists {
            "exists"
        } else {
            "deleted"
        };
        let record = line(node, event).arg("answer", answer.model_name());
        Ok(self.with_saga(record).await?.state("account", account))
    }

    /// Draws the provider's answer and applies it to the account.
    fn reply(&mut self, context: &mut SimContext) -> Reply {
        if !self.provider_repaired && self.beyond(DOWN_PERCENT, context) {
            return Reply::Down;
        }
        let roll = if self.provider_repaired {
            0
        } else {
            context.below(100)
        };
        let (status, missing) = if roll < PRESENT_PERCENT {
            if self.account_exists {
                (204, false)
            } else {
                (404, true)
            }
        } else if roll < PRESENT_PERCENT + BARE_NOT_FOUND_PERCENT {
            (404, false)
        } else {
            (503, false)
        };
        if status == 204 {
            self.account_exists = false;
        }
        Reply::Answer { status, missing }
    }

    /// The provider may delete the account and have nobody left to tell.
    fn maybe_lose_answer(&mut self, context: &mut SimContext) {
        if self.beyond(LOST_ANSWER_PERCENT, context) {
            self.account_exists = false;
        }
    }

    async fn erase_step(&mut self, slot: usize, context: &mut SimContext) -> Result<(), Violation> {
        let erase = match take(&mut self.erasers, slot) {
            None => match self.start_erase(context)? {
                Some(erase) => erase,
                None => return Ok(()),
            },
            Some(erase) => match erase.stage() {
                EraseStage::Provider => return self.inline(erase, context).await,
                EraseStage::Product | EraseStage::Commit(_) => {
                    erase.pass_product();
                    erase
                }
                EraseStage::Lock => erase,
            },
        };
        self.advance_erase(slot, erase, context).await
    }

    /// Sends a used key again, or a new one. The model has one erasure per subject, so in its scope
    /// a new key follows a commit only when the fence must reject it.
    fn start_erase(&mut self, context: &mut SimContext) -> Result<Option<Erase>, Violation> {
        let authenticated_at = self.session.authenticated_at;
        let key = if self.next_key > 0 && context.chance(REPLAY_PERCENT) {
            context.index(self.next_key)
        } else if self.scope != Scope::Model
            || self.ledger.latest().is_none()
            || self.ledger.fences(authenticated_at)
        {
            self.next_key += 1;
            self.next_key - 1
        } else {
            return Ok(None);
        };
        let uncommitted_replay = self.ledger.latest().is_some()
            && self.ledger.by_key(key).is_none()
            && !self.ledger.fences(authenticated_at);
        if self.scope == Scope::Model && uncommitted_replay {
            return Ok(None);
        }
        let delete = if self.planted == Some(Planted::DeleteRightAway) {
            ProductDelete::RightAway
        } else {
            ProductDelete::InUnitOfWork
        };
        Erase::start(&self.store, &self.rows, delete, key, authenticated_at)
            .map(Some)
            .map_err(|error| failed("erasure service", &error))
    }

    async fn advance_erase(
        &mut self,
        slot: usize,
        mut erase: Erase,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let result = erase.poll();
        let committed = self.find_commit(&erase, context.clock().now())?;
        if let Some(result) = result {
            return self.without_commit(&erase, result);
        }
        match erase.stage() {
            EraseStage::Lock => self.reached(Reached::WaitedForLock),
            EraseStage::Product => context.record(&line("erase", "EraseLock"))?,
            EraseStage::Commit(rows) => {
                let deleted: Vec<i64> = rows.into_iter().collect();
                context.record(&line("erase", "EraseProduct").state("deleted", deleted))?;
            }
            EraseStage::Provider => {
                ensure(committed, || {
                    "the inline attempt started without a committed operation".to_owned()
                })?;
                let record = self.with_saga(line("erase", "EraseCommit")).await?;
                context.record(&record.state("rows", self.row_tags()))?;
            }
        }
        put(&mut self.erasers, slot, erase);
        Ok(())
    }

    /// Finds the identity job of an operation the ledger does not know yet.
    fn find_commit(&mut self, erase: &Erase, now: Timestamp) -> Result<bool, Violation> {
        let known = |id| self.ledger.operations.iter().any(|known| known.id == id);
        let new = self
            .jobs()
            .jobs()
            .iter()
            .filter_map(|job| Some((operation_id(job)?, job.id)))
            .find(|(id, _)| !known(*id));
        let Some((id, job)) = new else {
            return Ok(false);
        };
        if self.ledger.latest().is_some() && !self.ledger.rows.is_empty() {
            self.reached(Reached::SecondErasure);
        }
        let operation = Operation {
            id,
            job,
            key: erase.key,
            fenced_at: now,
            state: ErasureState::Pending,
        };
        self.ledger.commit(operation, erase.authenticated_at)?;
        Ok(true)
    }

    /// An erase that ends without a commit replayed its key's receipt or met the fence.
    fn without_commit(
        &self,
        erase: &Erase,
        result: Result<ErasureOutcome, ErasureError>,
    ) -> Result<(), Violation> {
        let recorded = self.ledger.by_key(erase.key);
        match result {
            Ok(outcome) => {
                let same = recorded.is_some_and(|known| {
                    known.id == outcome.operation_id && known.state == outcome.status
                });
                ensure(same, || {
                    format!("key {} replayed {outcome:?} over {recorded:?}", erase.key)
                })?;
                self.reached(Reached::KeyReplayed);
                let completed = outcome.status == ErasureState::Completed;
                if completed && !self.ledger.rows.is_empty() {
                    self.reached(Reached::ReplayedOverNewRows);
                }
                Ok(())
            }
            Err(ErasureError::ProfileErased) => {
                ensure(recorded.is_none(), || {
                    format!("key {} was rejected instead of replayed", erase.key)
                })?;
                ensure(self.ledger.fences(erase.authenticated_at), || {
                    "the fence rejected an erasure by a newer session".to_owned()
                })?;
                self.reached(Reached::ErasureRejected);
                Ok(())
            }
            Err(error) => Err(failed("erase", &error)),
        }
    }

    /// The inline attempt. Once its timeout has passed, the provider's answer comes too late.
    async fn inline(
        &mut self,
        mut erase: Erase,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let (result, answer) = if let Some(result) = erase.poll() {
            self.reached(Reached::InlineTimedOut);
            self.maybe_lose_answer(context);
            (Some(result), DeletionAnswer::Retryable)
        } else {
            let reply = self.reply(context);
            erase.answer(reply);
            (erase.poll(), answer_of(reply))
        };
        let outcome = result
            .ok_or_else(|| Violation::new("the inline attempt did not end with its answer"))?
            .map_err(|error| failed("erase", &error))?;
        let Some(operation) = self.ledger.by_key(erase.key) else {
            return Err(Violation::new("the erasure returned without an operation"));
        };
        ensure(outcome.operation_id == operation.id, || {
            format!("the erasure returned operation {}", outcome.operation_id)
        })?;
        if outcome.status == ErasureState::Completed {
            let stored = self.state(operation).await?;
            ensure(stored == ErasureState::Completed, || {
                format!("the erasure answered completed while it is {stored:?}")
            })?;
            self.reached(Reached::InlineCompleted);
        }
        let record = self.answered("erase", "Inline", answer).await?;
        context.record(&record)
    }

    /// The model rolls one erasure back per run.
    fn crash_erase(&mut self, slot: usize, context: &mut SimContext) -> Result<(), Violation> {
        let Some(erase) = take(&mut self.erasers, slot) else {
            return Ok(());
        };
        if !erase.holds_lock() {
            if erase.stage() == EraseStage::Provider {
                self.reached(Reached::CrashAfterCommit);
                self.maybe_lose_answer(context);
            }
            return Ok(());
        }
        if self.scope == Scope::Model && self.crashed {
            put(&mut self.erasers, slot, erase);
            return Ok(());
        }
        self.crashed = true;
        if matches!(erase.stage(), EraseStage::Commit(_)) {
            self.reached(Reached::CrashBeforeCommit);
        }
        drop(erase);
        context.record(&line("erase", "EraseCrash").state("rows", self.row_tags()))
    }

    async fn user_step(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        if let Some(write) = self.write.take() {
            return self.advance_write(write, context);
        }
        if self.session.logins < MAX_LOGINS && context.chance(LOGIN_PERCENT) {
            return self.login(context).await;
        }
        self.start_write(context)
    }

    fn start_write(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let guard = if self.planted == Some(Planted::UnguardedWrite) {
            WriteGuard::Skipped
        } else {
            WriteGuard::Guarded
        };
        let Session {
            tag,
            authenticated_at,
            ..
        } = self.session;
        let write = GuardedWrite::start(&self.store, &self.rows, guard, tag, authenticated_at);
        self.advance_write(write, context)
    }

    /// Beyond the model, a login after the account is gone onboards the subject again.
    async fn login(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        tokio::time::advance(LOGIN_TICK).await;
        self.session = Session {
            tag: self.session.tag + 1,
            authenticated_at: context.clock().now(),
            logins: self.session.logins + 1,
        };
        if self.scope != Scope::Model {
            self.account_exists = true;
        }
        context.record(&line("user", "Tick").state("now", self.session.tag))?;
        context.record(&line("user", "Login").state("authAt", self.session.tag))
    }

    fn advance_write(
        &mut self,
        mut write: GuardedWrite,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let Some(result) = write.poll() else {
            self.reached(Reached::WaitedForLock);
            self.write = Some(write);
            return Ok(());
        };
        let fenced = self.ledger.fences(write.authenticated_at);
        match result {
            Ok(()) => {
                ensure(!fenced, || {
                    "a fenced session wrote a product row".to_owned()
                })?;
                self.ledger.rows.insert(write.tag);
                context.record(&line("user", "RequestGuarded").state("rows", self.row_tags()))
            }
            Err(ErasureError::ProfileErased) => {
                ensure(fenced, || {
                    "the fence rejected a write by a newer session".to_owned()
                })?;
                context.record(&line("user", "RequestRejected"))
            }
            Err(error) => Err(failed("guarded write", &error)),
        }
    }

    async fn worker_step(
        &mut self,
        slot: usize,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        match take(&mut self.slots, slot) {
            None => self.claim(slot, context).await,
            Some(Slot::Unsettled(lease, error)) => {
                self.settle(&lease, &error, context.clock().now()).await
            }
            Some(Slot::Running(mut attempt)) if attempt.stalled => {
                attempt.stalled = false;
                put(&mut self.slots, slot, Slot::Running(attempt));
                Ok(())
            }
            Some(Slot::Running(attempt)) => self.delete(slot, attempt, context).await,
        }
    }

    async fn claim(&mut self, slot: usize, context: &mut SimContext) -> Result<(), Violation> {
        let worker = worker_name(slot);
        let now = context.clock().now();
        let expired = self.ledger.latest().is_some_and(|operation| {
            self.job(operation).is_some_and(|job| {
                job.status == JobStatus::Running
                    && job.locked_until.is_some_and(|until| until <= now)
            })
        });
        let claimed = self
            .jobs()
            .claim(worker, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
            .await
            .map_err(|error| failed("claim", &error))?;
        if expired {
            self.reached(Reached::LeaseExpired);
            let record = self.with_saga(line(worker, "LeaseExpiry")).await?;
            // The sweep and the claim are one call, and the model has the job pending in between.
            let record = match claimed {
                Some(_) => record.state("job", "pending"),
                None => record,
            };
            context.record(&record)?;
        }
        let Some(job) = claimed else {
            return Ok(());
        };
        context.record(&line(worker, "Claim").state("attempts", job.attempts))?;
        let mut attempt = Attempt::start(&self.store, job, worker, context.chance(STALL_PERCENT));
        let ended = attempt.poll();
        ensure(ended.is_none() && attempt.at_provider(), || {
            format!("the handler ended before it called the provider: {ended:?}")
        })?;
        put(&mut self.slots, slot, Slot::Running(attempt));
        Ok(())
    }

    /// The runner stops a handler whose heartbeat fails. Beyond the model, the provider's answer
    /// can come first.
    async fn delete(
        &mut self,
        slot: usize,
        mut attempt: Attempt,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let now = context.clock().now();
        let owned = self
            .jobs()
            .owns_lease_despite_cancellation(&attempt.lease, now);
        let cancelled = owned && !self.jobs().owns_lease(&attempt.lease, now);
        if self.beyond(UNNOTICED_PERCENT, context) {
            if !owned {
                self.reached(Reached::UnnoticedLeaseLoss);
            }
        } else if !self
            .jobs()
            .heartbeat(&attempt.lease, LEASE, now)
            .await
            .map_err(|error| failed("heartbeat", &error))?
        {
            self.reached(Reached::LeaseLost);
            return Ok(());
        }
        let was_failed = self
            .ledger
            .latest()
            .is_some_and(|operation| operation.state == ErasureState::Failed);
        let reply = self.reply(context);
        let answer = answer_of(reply);
        attempt.answer(reply);
        let result = attempt
            .poll()
            .ok_or_else(|| Violation::new("the handler did not end with the provider's answer"))?;
        let deleted = matches!(
            answer,
            DeletionAnswer::Deleted | DeletionAnswer::MissingAccount
        );
        match result {
            Ok(()) => {
                ensure(owned && deleted, || {
                    format!("the handler succeeded on {reply:?}, lease owned: {owned}")
                })?;
                self.reached(Reached::WorkerCompleted);
                if cancelled {
                    self.reached(Reached::CompletedDespiteCancellation);
                }
            }
            Err(error) => {
                if owned && deleted && was_failed {
                    self.reached(Reached::CompletionOfFailedRefused);
                }
                if answer == DeletionAnswer::Rejected {
                    self.reached(Reached::Rejected);
                }
                if self.beyond(UNSETTLED_PERCENT, context) {
                    put(&mut self.slots, slot, Slot::Unsettled(attempt.lease, error));
                } else {
                    self.settle(&attempt.lease, &error, now).await?;
                }
            }
        }
        let record = self
            .answered(worker_name(slot), "WorkerDelete", answer)
            .await?;
        context.record(&record)
    }

    /// Records a failed attempt the way the job runner does.
    async fn settle(
        &self,
        lease: &JobLease,
        error: &JobError,
        now: Timestamp,
    ) -> Result<(), Violation> {
        let jobs = self.jobs();
        if let Some(delay) = error.deferral() {
            self.reached(Reached::Deferred);
            let run_after = SignedDuration::try_from(delay)
                .ok()
                .and_then(|delay| now.checked_add(delay).ok())
                .ok_or_else(|| Violation::new("the deferral overflows the clock"))?;
            let released = jobs
                .release(lease, run_after, ReleaseReason::Deferred, now)
                .await
                .map_err(|error| failed("release", &error))?;
            return support::cancel_if_refused(jobs, lease, released, now).await;
        }
        let retryable = error.is_retryable();
        let disposition = jobs
            .record_failure(lease, retryable, now, &error.to_string(), now)
            .await
            .map_err(|error| failed("record_failure", &error))?;
        if retryable && disposition == Some(baukit_jobs::FailureDisposition::Failed) {
            self.reached(Reached::AttemptsExhausted);
        }
        support::cancel_if_refused(jobs, lease, disposition, now).await
    }

    /// An operator requeues the failed identity job. Half the time the cause is repaired and the
    /// operator follows the job to its end.
    async fn operator_step(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        if self.scope == Scope::Beyond && context.chance(CANCEL_PERCENT) {
            return self.cancel(context.clock().now()).await;
        }
        let failed_job = self
            .ledger
            .latest()
            .filter(|operation| operation.state == ErasureState::Failed)
            .and_then(|operation| self.job(operation))
            .filter(|job| job.status == JobStatus::Failed);
        let Some(job) = failed_job else {
            return Ok(());
        };
        if !context.chance(REQUEUE_PERCENT) {
            return Ok(());
        }
        let now = context.clock().now();
        let alone = self.scope == Scope::JobRequeuedAlone;
        let requeued = if alone {
            self.jobs()
                .requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &[job.id], now)
        } else {
            self.store
                .requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &[job.id], now)
        }
        .map_err(|error| failed("requeue", &error))?;
        ensure(requeued == [job.id], || {
            format!("the requeue took {requeued:?} instead of job {}", job.id)
        })?;
        if alone {
            self.ledger.requeue_job_alone();
        } else {
            self.ledger.requeue();
        }
        self.reached(Reached::Requeued);
        let record = self.with_saga(line("operator", "OperatorRequeue")).await?;
        context.record(&record)?;
        if !alone && context.chance(FOLLOW_UP_PERCENT) {
            return self.follow_requeue(context).await;
        }
        Ok(())
    }

    /// Cancels the job of the latest operation. The checks after the step expect a failed operation
    /// for a job that was pending, and never a pending operation without a job to finish it.
    async fn cancel(&self, now: Timestamp) -> Result<(), Violation> {
        let Some(job) = self
            .ledger
            .latest()
            .and_then(|operation| self.job(operation))
        else {
            return Ok(());
        };
        let accepted = self
            .jobs()
            .request_cancellation(job.id, now)
            .await
            .map_err(|error| failed("cancel", &error))?;
        let active = matches!(job.status, JobStatus::Pending | JobStatus::Running);
        ensure(accepted == active, || {
            format!("cancelling a {:?} job returned {accepted}", job.status)
        })?;
        match job.status {
            JobStatus::Pending => self.reached(Reached::CancelledPending),
            JobStatus::Running => self.reached(Reached::CancelledRunning),
            JobStatus::Succeeded | JobStatus::Failed | JobStatus::Cancelled => {}
        }
        Ok(())
    }

    /// After a requeue and a provider that answers, the operation completes, and a login after the
    /// fence is admitted. Erase requests in the subject lock's queue would go first, so the check
    /// needs an empty queue.
    async fn follow_requeue(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let locked = self
            .erasers
            .iter()
            .flatten()
            .any(|erase| erase.stage() != EraseStage::Provider);
        let free = self.slots.iter().position(Option::is_none);
        let (Some(slot), None, false) = (free, &self.write, locked) else {
            return Ok(());
        };
        self.claim(slot, context).await?;
        let Some(Slot::Running(attempt)) = take(&mut self.slots, slot) else {
            return Err(Violation::new("no worker could claim the requeued job"));
        };
        self.provider_repaired = true;
        let deleted = self.delete(slot, attempt, context).await;
        self.provider_repaired = false;
        deleted?;
        self.observe_operations().await?;
        let state = self.ledger.latest().map(|operation| operation.state);
        ensure(state == Some(ErasureState::Completed), || {
            format!("the requeued operation is {state:?} after the provider answered")
        })?;
        self.login(context).await?;
        self.start_write(context)?;
        ensure(self.ledger.rows.contains(&self.session.tag), || {
            "a login after the requeued erasure is still locked out".to_owned()
        })?;
        self.reached(Reached::RequeueCompleted);
        Ok(())
    }

    async fn observe_operations(&mut self) -> Result<(), Violation> {
        for index in 0..self.ledger.operations.len() {
            let Some(operation) = self.ledger.operations.get(index) else {
                continue;
            };
            let state = self.state(operation).await?;
            let job = self.job(operation).map(|job| job.status);
            let (failed, job_failed) = (
                state == ErasureState::Failed,
                job == Some(JobStatus::Failed),
            );
            let left_behind = self.scope == Scope::JobRequeuedAlone && failed;
            ensure(failed == job_failed || left_behind, || {
                format!("operation {index} is {state:?} while its job is {job:?}")
            })?;
            self.ledger
                .observe(index, state, self.account_exists, job)?;
        }
        Ok(())
    }

    fn crash_worker(&mut self, slot: usize, context: &mut SimContext) {
        match take(&mut self.slots, slot) {
            None => {}
            Some(Slot::Unsettled(_, error)) => {
                self.reached(Reached::WorkerCrashed);
                if !error.is_retryable() && error.deferral().is_none() {
                    self.reached(Reached::CrashBeforeJobFailure);
                }
            }
            Some(Slot::Running(_)) => {
                self.reached(Reached::WorkerCrashed);
                self.maybe_lose_answer(context);
            }
        }
    }
}

fn line(node: &str, event: &str) -> TraceRecord {
    TraceRecord::new(MODEL, node, event).arg("subject", SUBJECT)
}

const fn answer_of(reply: Reply) -> DeletionAnswer {
    match reply {
        Reply::Answer { status, missing } => deletion_answer(status, missing),
        Reply::Down => DeletionAnswer::Retryable,
    }
}

impl ErasureSagaSim {
    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        match actor {
            0..USER => self.erase_step(actor, context).await,
            USER => self.user_step(context).await,
            OPERATOR => self.operator_step(context).await,
            _ => self.worker_step(actor - FIRST_SLOT, context).await,
        }
    }

    fn crash(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        match actor {
            0..USER => self.crash_erase(actor, context)?,
            USER => self.write = None,
            OPERATOR => {}
            _ => self.crash_worker(actor - FIRST_SLOT, context),
        }
        Ok(())
    }

    async fn check(&mut self) -> Result<(), Violation> {
        let stored = self.store.snapshot().operations.len();
        ensure(stored == self.ledger.operations.len(), || {
            format!("the store holds {stored} operations nobody saw commit")
        })?;
        self.observe_operations().await?;
        for job in self.jobs().jobs() {
            self.ledger.observe_job(&job)?;
        }
        self.ledger.check_rows(&self.rows.lock())
    }
}

/// A simulation whose store may have refused its settings, which the first choice reports.
struct Started(Result<ErasureSagaSim, ErasureError>);

impl Started {
    fn sim(&mut self) -> Result<&mut ErasureSagaSim, Violation> {
        self.0.as_mut().map_err(|error| failed("setup", error))
    }
}

impl Simulation for Started {
    fn actors(&self) -> usize {
        OPERATOR + 1
    }

    async fn setup(&mut self, _: &mut SimContext) -> Result<(), Violation> {
        self.sim().map(drop)
    }

    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        self.sim()?.step(actor, context).await
    }

    async fn crash(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        self.sim()?.crash(actor, context)
    }

    async fn check(&mut self, _: &SimContext) -> Result<(), Violation> {
        self.sim()?.check().await
    }
}

fn worker_name(slot: usize) -> &'static str {
    SLOTS.get(slot).copied().unwrap_or("no such worker")
}

fn run(scope: Scope, seed: u64, planted: Option<Planted>) -> Result<String, SimFailure> {
    run_seed(&untraced(scope), seed, |context| {
        Started(ErasureSagaSim::new(
            context,
            scope,
            planted,
            &Coverage::default(),
        ))
    })
    .map(|trace| trace.to_ndjson())
}

fn holds_on_every_seed(
    config: &SimConfig,
    scope: Scope,
    expected: &[Reached],
) -> Result<(), SimError> {
    let coverage = Coverage::default();
    let passed = run_env_seeds(config, DEFAULT_SEEDS, |context| {
        Started(ErasureSagaSim::new(context, scope, None, &coverage))
    })?;
    assert!(passed >= 1);
    if passed >= DEFAULT_SEEDS {
        let reached = coverage.lock();
        for event in expected {
            assert!(
                reached.contains_key(event),
                "{passed} seeds never reached {event:?}: {reached:?}"
            );
        }
    }
    Ok(())
}

/// The first failing seed of a planted bug, after checking that it replays the same failure.
fn first_failure(planted: Planted) -> Option<SimFailure> {
    let failure =
        (1..=DEFAULT_SEEDS).find_map(|seed| run(Scope::Model, seed, Some(planted)).err())?;
    let replay = run(Scope::Model, failure.seed, Some(planted)).err();
    assert_eq!(replay.as_ref(), Some(&failure));
    let message = failure.to_string();
    assert!(
        message.ends_with(&format!("reproduce with BAUKIT_SIM_SEED={}", failure.seed)),
        "{message}"
    );
    Some(failure)
}

#[test]
fn erasure_saga_holds_on_every_seed() -> Result<(), SimError> {
    holds_on_every_seed(&config(), Scope::Model, &MODEL_REACHES)
}

#[test]
fn erasures_beyond_the_model_hold_on_every_seed() -> Result<(), SimError> {
    holds_on_every_seed(&untraced(Scope::Beyond), Scope::Beyond, &BEYOND_REACHES)
}

#[test]
fn a_job_requeued_alone_never_completes_its_failed_operation() -> Result<(), SimError> {
    holds_on_every_seed(
        &untraced(Scope::JobRequeuedAlone),
        Scope::JobRequeuedAlone,
        &JOB_ALONE_REACHES,
    )
}

#[test]
fn one_seed_gives_the_same_trace_bytes_twice() -> Result<(), SimFailure> {
    for scope in [Scope::Model, Scope::Beyond] {
        let first = run(scope, 17, None)?;
        assert!(!first.is_empty());
        assert_eq!(first, run(scope, 17, None)?);
        assert_ne!(first, run(scope, 18, None)?);
    }
    Ok(())
}

#[test]
fn a_product_delete_outside_the_unit_of_work_is_found_and_replays() {
    let failure = first_failure(Planted::DeleteRightAway).expect("a seed finds the bug");
    assert!(
        failure.to_string().contains("but the commits leave"),
        "{failure}"
    );
}

#[test]
fn a_product_write_without_the_fence_is_found_and_replays() {
    let failure = first_failure(Planted::UnguardedWrite).expect("a seed finds the bug");
    assert!(
        failure
            .to_string()
            .contains("a fenced session wrote a product row"),
        "{failure}"
    );
}

#[test]
fn the_golden_seeds_match_the_traces_the_model_accepts() -> Result<(), SimFailure> {
    let goldens = [
        (
            22,
            include_str!("../../../../models/ErasureSaga/traces/sim_seed22.ndjson"),
        ),
        (
            47,
            include_str!("../../../../models/ErasureSaga/traces/sim_seed47.ndjson"),
        ),
    ];
    for (seed, golden) in goldens {
        assert_eq!(run(Scope::Model, seed, None)?, golden, "seed {seed}");
    }
    Ok(())
}
