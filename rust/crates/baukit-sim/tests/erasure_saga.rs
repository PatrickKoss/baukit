//! ErasureSaga simulation: one subject's erasure with an erase request, its inline identity
//! attempt, a user who logs in and writes, and three identity-deletion workers on
//! `MemoryJobStore`. Workers fail, stall past their lease and crash, and the clock jumps. The
//! IdP's answers go through `baukit_erasure::kernel`, and product writes are fenced by
//! `kernel::fence_rejects`. Every model step writes an ErasureSaga trace line
//! (`models/ErasureSaga/README.md`), and the invariants hold after every choice: the saga only
//! moves forward, and the operation completes only once every deleter finished.

use std::{collections::BTreeSet, time::Duration};

use baukit_core::clock::Clock;
use baukit_erasure::{
    IDENTITY_DELETE_JOB_TYPE,
    kernel::{DeletionAnswer, FenceRow, deletion_answer, deletion_status_outcome, fence_rejects},
};
use baukit_jobs::{Job, JobLease, JobStatus, JobStore, MemoryJobStore, NewJob, StoreError};
use baukit_sim::{
    SimConfig, SimContext, SimError, SimFailure, Simulation, Violation, ensure, run_env_seeds,
    run_seed,
};
use baukit_trace::TraceRecord;
use jiff::Timestamp;
use uuid::Uuid;

const MODEL: &str = "ErasureSaga";
const SUBJECT: &str = "alice";
const MAX_ATTEMPTS: u32 = 2;
const LEASE: Duration = Duration::from_secs(30);
const SLOTS: [&str; 3] = ["w1", "w2", "w3"];
const ERASE: usize = 0;
const USER: usize = 1;
const FIRST_SLOT: usize = 2;
const MAX_LOGINS: u32 = 6;
const LOGIN_PERCENT: u64 = 30;
const PRESENT_PERCENT: u64 = 55;
const BARE_NOT_FOUND_PERCENT: u64 = 15;
const STALL_PERCENT: u64 = 25;
const DEFAULT_SEEDS: u64 = 200;
const GOLDEN_SEED: u64 = 47;
const NO_FENCE: i64 = -1;

/// The operation's state, `op` in the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    None,
    Pending,
    Completed,
    Failed,
}

impl Operation {
    const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Pending => 1,
            Self::Completed | Self::Failed => 2,
        }
    }
}

/// Where the erase request is, `ePc` in the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EraseStep {
    Idle,
    Locked,
    Erased,
    Committed,
    Done,
}

/// A bug planted in the operation record, for the tests that prove the invariants catch it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Planted {
    /// A worker reports the operation completed as soon as it claims the job.
    DoneBeforeDeleting,
    /// A retryable answer resets the operation to none.
    StepBack,
}

/// What a deleter asks the IdP to answer.
#[derive(Clone, Copy, Debug)]
enum Reply {
    /// 204 while the account exists, the missing-user 404 after.
    Present,
    BareNotFound,
    Unavailable,
}

impl Reply {
    fn draw(context: &mut SimContext) -> Self {
        let roll = context.below(100);
        if roll < PRESENT_PERCENT {
            Self::Present
        } else if roll < PRESENT_PERCENT + BARE_NOT_FOUND_PERCENT {
            Self::BareNotFound
        } else {
            Self::Unavailable
        }
    }

    const fn status(self, account_exists: bool) -> (u16, bool) {
        match self {
            Self::Present if account_exists => (204, false),
            Self::Present => (404, true),
            Self::BareNotFound => (404, false),
            Self::Unavailable => (503, false),
        }
    }
}

/// The product side of the subject: rows, the IdP account, the operation and its fence.
#[derive(Debug)]
struct Subject {
    now: i64,
    auth_at: i64,
    rows: BTreeSet<i64>,
    account_exists: bool,
    operation: Operation,
    erased_at: i64,
    erase: EraseStep,
    deleted: BTreeSet<i64>,
    crashed: bool,
    logins: u32,
}

impl Subject {
    fn new() -> Self {
        Self {
            now: 0,
            auth_at: 0,
            rows: BTreeSet::from([0]),
            account_exists: true,
            operation: Operation::None,
            erased_at: NO_FENCE,
            erase: EraseStep::Idle,
            deleted: BTreeSet::new(),
            crashed: false,
            logins: 0,
        }
    }

    fn fence(&self) -> Option<FenceRow> {
        (self.erased_at > NO_FENCE).then_some(FenceRow {
            erased_at: self.erased_at,
            unfinished_operation: self.operation != Operation::Completed,
        })
    }

    const fn lock_held(&self) -> bool {
        matches!(self.erase, EraseStep::Locked | EraseStep::Erased)
    }

    fn rows(&self) -> Vec<i64> {
        self.rows.iter().copied().collect()
    }

    /// Calls the IdP and returns the answer it gave and whether the deleter accepts it.
    fn delete_account(&mut self, reply: Reply) -> (DeletionAnswer, bool) {
        let (status, missing) = reply.status(self.account_exists);
        let answer = deletion_answer(status, missing);
        if answer == DeletionAnswer::Deleted {
            self.account_exists = false;
        }
        (answer, deletion_status_outcome(status, missing).is_ok())
    }

    const fn account(&self) -> &'static str {
        if self.account_exists {
            "exists"
        } else {
            "deleted"
        }
    }
}

#[derive(Clone, Debug)]
struct Held {
    lease: JobLease,
    stalled: bool,
}

struct ErasureSagaSim {
    jobs: MemoryJobStore,
    job: Option<Uuid>,
    job_removed: bool,
    subject: Subject,
    slots: [Option<Held>; SLOTS.len()],
    planted: Option<Planted>,
    seen_operation: Operation,
    seen_job: Option<(u32, JobStatus)>,
}

impl ErasureSagaSim {
    fn new(planted: Option<Planted>) -> Self {
        Self {
            jobs: MemoryJobStore::new(),
            job: None,
            job_removed: false,
            subject: Subject::new(),
            slots: [None, None, None],
            planted,
            seen_operation: Operation::None,
            seen_job: None,
        }
    }

    fn row(&self) -> Option<Job> {
        let job = self.job?;
        self.jobs.jobs().into_iter().find(|row| row.id == job)
    }

    fn job_name(&self) -> &'static str {
        if self.job_removed {
            return "done";
        }
        match self.row().map(|row| row.status) {
            None => "none",
            Some(JobStatus::Pending) => "pending",
            Some(JobStatus::Running) => "running",
            Some(JobStatus::Succeeded | JobStatus::Cancelled) => "done",
            Some(JobStatus::Failed) => "failed",
        }
    }

    fn saga_line(&self, node: &str, event: &str, answer: DeletionAnswer) -> TraceRecord {
        line(node, event)
            .arg("answer", answer.model_name())
            .state("op", self.subject.operation.name())
            .state("job", self.job_name())
            .state("account", self.subject.account())
    }

    async fn erase_step(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        match self.subject.erase {
            EraseStep::Idle if self.subject.operation == Operation::None => {
                self.subject.erase = EraseStep::Locked;
                context.record(&line("erase", "EraseLock"))
            }
            EraseStep::Locked => {
                self.subject.deleted = self.subject.rows.clone();
                self.subject.erase = EraseStep::Erased;
                let deleted: Vec<i64> = self.subject.deleted.iter().copied().collect();
                context.record(&line("erase", "EraseProduct").state("deleted", deleted))
            }
            EraseStep::Erased => self.commit(context).await,
            EraseStep::Committed => self.inline(context).await,
            EraseStep::Idle | EraseStep::Done => Ok(()),
        }
    }

    async fn commit(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let now = context.clock().now();
        let mut job = NewJob::new_at(
            IDENTITY_DELETE_JOB_TYPE,
            serde_json::Value::Null,
            MAX_ATTEMPTS,
            now,
        );
        job.id = Uuid::from_u64_pair(context.seed(), 0);
        let outcome = self
            .jobs
            .enqueue(job)
            .await
            .map_err(|error| store_violation(&error))?;
        self.job = Some(outcome.job.id);
        let deleted = std::mem::take(&mut self.subject.deleted);
        self.subject.rows.retain(|row| !deleted.contains(row));
        self.subject.operation = Operation::Pending;
        self.subject.erased_at = self.subject.now;
        self.subject.erase = EraseStep::Committed;
        let record = line("erase", "EraseCommit")
            .state("op", self.subject.operation.name())
            .state("job", self.job_name())
            .state("rows", self.subject.rows());
        context.record(&record)
    }

    /// The inline attempt runs only while no worker claimed the job. Success completes the
    /// operation and removes the job, like `complete_reserved`.
    async fn inline(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let reply = Reply::draw(context);
        self.subject.erase = EraseStep::Done;
        let pending = self
            .row()
            .is_some_and(|row| row.status == JobStatus::Pending);
        let (status, missing) = reply.status(self.subject.account_exists);
        let mut answer = deletion_answer(status, missing);
        if pending {
            let (given, accepted) = self.subject.delete_account(reply);
            answer = given;
            if accepted {
                self.subject.operation = Operation::Completed;
                self.remove_job(context.clock().now()).await?;
            }
        }
        context.record(&self.saga_line("erase", "Inline", answer))
    }

    async fn remove_job(&mut self, now: Timestamp) -> Result<(), Violation> {
        let Some(job) = self.job else {
            return Err(Violation::new("the inline attempt found no job to remove"));
        };
        let removed = self
            .jobs
            .request_cancellation(job, now)
            .await
            .map_err(|error| store_violation(&error))?;
        ensure(removed, || {
            format!("pending job {job} could not be removed")
        })?;
        self.job_removed = true;
        Ok(())
    }

    fn crash_erase(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        if !self.subject.lock_held() || self.subject.crashed {
            return Ok(());
        }
        self.subject.crashed = true;
        self.subject.erase = EraseStep::Idle;
        self.subject.deleted.clear();
        context.record(&line("erase", "EraseCrash").state("rows", self.subject.rows()))
    }

    fn user_step(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        if self.subject.logins < MAX_LOGINS && context.chance(LOGIN_PERCENT) {
            self.subject.logins += 1;
            self.subject.now += 1;
            context.record(&line("user", "Tick").state("now", self.subject.now))?;
            self.subject.auth_at = self.subject.now;
            return context.record(&line("user", "Login").state("authAt", self.subject.auth_at));
        }
        if self.subject.lock_held() {
            return Ok(());
        }
        if fence_rejects(self.subject.fence(), Some(self.subject.auth_at)) {
            return context.record(&line("user", "RequestRejected"));
        }
        self.subject.rows.insert(self.subject.auth_at);
        context.record(&line("user", "RequestGuarded").state("rows", self.subject.rows()))
    }

    async fn claim(&mut self, slot: usize, context: &mut SimContext) -> Result<(), Violation> {
        let worker = slot_name(slot)?;
        let now = context.clock().now();
        let before = self.row();
        let claimed = self
            .jobs
            .claim(worker, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
            .await
            .map_err(|error| store_violation(&error))?;
        let expired = before.is_some_and(|row| {
            row.status == JobStatus::Running && row.locked_until.is_some_and(|until| until <= now)
        });
        if expired {
            if self
                .row()
                .is_some_and(|row| row.status == JobStatus::Failed)
            {
                self.subject.operation = Operation::Failed;
            }
            let record = line(worker, "LeaseExpiry")
                .state("op", self.subject.operation.name())
                .state(
                    "job",
                    if claimed.is_some() {
                        "pending"
                    } else {
                        self.job_name()
                    },
                );
            context.record(&record)?;
        }
        let Some(job) = claimed else {
            return Ok(());
        };
        context.record(&line(worker, "Claim").state("attempts", job.attempts))?;
        if self.planted == Some(Planted::DoneBeforeDeleting) {
            self.subject.operation = Operation::Completed;
        }
        let held = Held {
            lease: JobLease::new(job.id, worker, job.attempts),
            stalled: context.chance(STALL_PERCENT),
        };
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = Some(held);
        }
        Ok(())
    }

    /// A stalled worker waits one step; a worker whose lease ran out drops the job before it
    /// calls the IdP, as the runner cancels a handler whose heartbeat failed.
    async fn delete(
        &mut self,
        slot: usize,
        mut held: Held,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let worker = slot_name(slot)?;
        if held.stalled {
            held.stalled = false;
            if let Some(entry) = self.slots.get_mut(slot) {
                *entry = Some(held);
            }
            return Ok(());
        }
        let now = context.clock().now();
        let live = self
            .jobs
            .heartbeat(&held.lease, LEASE, now)
            .await
            .map_err(|error| store_violation(&error))?;
        if !live {
            return Ok(());
        }
        let (answer, accepted) = self.subject.delete_account(Reply::draw(context));
        if accepted {
            self.subject.operation = Operation::Completed;
            let owned = self
                .jobs
                .complete(&held.lease, now)
                .await
                .map_err(|error| store_violation(&error))?;
            ensure(owned, || {
                format!("{worker} lost the job between its heartbeat and its completion")
            })?;
        } else {
            let retry = answer == DeletionAnswer::Retryable && held.lease.attempt < MAX_ATTEMPTS;
            if !retry {
                self.subject.operation = Operation::Failed;
            } else if self.planted == Some(Planted::StepBack) {
                self.subject.operation = Operation::None;
            }
            self.jobs
                .record_failure(&held.lease, retry, now, "simulated IdP failure", now)
                .await
                .map_err(|error| store_violation(&error))?;
        }
        context.record(&self.saga_line(worker, "WorkerDelete", answer))
    }

    fn check_forward(&self) -> Result<(), Violation> {
        let (before, after) = (self.seen_operation, self.subject.operation);
        ensure(after.rank() >= before.rank(), || {
            format!(
                "the operation went back from {} to {}",
                before.name(),
                after.name()
            )
        })?;
        ensure(before.rank() < 2 || before == after, || {
            format!("the operation left {} for {}", before.name(), after.name())
        })?;
        let (Some((attempts, status)), Some(row)) = (self.seen_job, self.row()) else {
            return Ok(());
        };
        ensure(row.attempts >= attempts, || {
            format!("job attempts dropped from {attempts} to {}", row.attempts)
        })?;
        ensure(!is_terminal(status) || row.status == status, || {
            format!("the job left terminal {status:?} for {:?}", row.status)
        })
    }

    /// No completion before every deleter finished: a completed operation has no claimable or
    /// running job left, no worker holding it, no IdP account and no row from a fenced session.
    fn check_completion(&self, now: Timestamp) -> Result<(), Violation> {
        if self.subject.operation != Operation::Completed {
            return Ok(());
        }
        let open = self
            .row()
            .filter(|_| !self.job_removed)
            .filter(|row| matches!(row.status, JobStatus::Pending | JobStatus::Running));
        ensure(open.is_none(), || {
            format!(
                "the operation completed while its job is still {}",
                self.job_name()
            )
        })?;
        let holding = self.slots.iter().flatten().any(|held| {
            self.row().is_some_and(|row| {
                row.status == JobStatus::Running
                    && row.attempts == held.lease.attempt
                    && row.locked_until.is_some_and(|until| until > now)
            })
        });
        ensure(!holding, || {
            "the operation completed while a deleter still holds its job".to_owned()
        })?;
        ensure(!self.subject.account_exists, || {
            "the operation completed while the IdP account exists".to_owned()
        })?;
        let erased_at = self.subject.erased_at;
        ensure(self.subject.rows.iter().all(|&row| row > erased_at), || {
            format!(
                "the operation completed with rows {:?} from sessions at or before the fence {erased_at}",
                self.subject.rows
            )
        })
    }
}

fn line(node: &str, event: &str) -> TraceRecord {
    TraceRecord::new(MODEL, node, event).arg("subject", SUBJECT)
}

const fn is_terminal(status: JobStatus) -> bool {
    matches!(
        status,
        JobStatus::Succeeded | JobStatus::Failed | JobStatus::Cancelled
    )
}

fn slot_name(slot: usize) -> Result<&'static str, Violation> {
    SLOTS
        .get(slot)
        .copied()
        .ok_or_else(|| Violation::new(format!("no slot {slot}")))
}

fn store_violation(error: &StoreError) -> Violation {
    Violation::new(format!("store call failed: {error}"))
}

impl Simulation for ErasureSagaSim {
    fn actors(&self) -> usize {
        FIRST_SLOT + SLOTS.len()
    }

    async fn setup(&mut self, _: &mut SimContext) -> Result<(), Violation> {
        Ok(())
    }

    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        match actor {
            ERASE => self.erase_step(context).await,
            USER => self.user_step(context),
            _ => {
                let slot = actor - FIRST_SLOT;
                match self.slots.get_mut(slot).and_then(Option::take) {
                    Some(held) => self.delete(slot, held, context).await,
                    None => self.claim(slot, context).await,
                }
            }
        }
    }

    async fn crash(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        if actor == ERASE {
            return self.crash_erase(context);
        }
        if let Some(slot) = actor
            .checked_sub(FIRST_SLOT)
            .and_then(|slot| self.slots.get_mut(slot))
        {
            *slot = None;
        }
        Ok(())
    }

    async fn check(&mut self, context: &SimContext) -> Result<(), Violation> {
        self.check_forward()?;
        self.check_completion(context.clock().now())?;
        self.seen_operation = self.subject.operation;
        self.seen_job = self.row().map(|row| (row.attempts, row.status));
        Ok(())
    }
}

fn config() -> SimConfig {
    SimConfig::new("erasure_saga")
}

fn quiet() -> SimConfig {
    SimConfig {
        trace_dir: None,
        ..config()
    }
}

/// The first failing seed of a planted bug, after checking that it replays the same failure.
fn first_failure(planted: Planted) -> Option<SimFailure> {
    let failure = (1..=DEFAULT_SEEDS)
        .find_map(|seed| run_seed(&quiet(), seed, |_| ErasureSagaSim::new(Some(planted))).err())?;
    let replay = run_seed(&quiet(), failure.seed, |_| {
        ErasureSagaSim::new(Some(planted))
    })
    .err();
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
    let passed = run_env_seeds(&config(), DEFAULT_SEEDS, |_| ErasureSagaSim::new(None))?;
    assert!(passed >= 1);
    Ok(())
}

#[test]
fn one_seed_gives_the_same_trace_bytes_twice() -> Result<(), SimFailure> {
    let first = run_seed(&quiet(), 17, |_| ErasureSagaSim::new(None))?;
    let second = run_seed(&quiet(), 17, |_| ErasureSagaSim::new(None))?;
    assert!(!first.is_empty());
    assert_eq!(first.to_ndjson(), second.to_ndjson());
    let other = run_seed(&quiet(), 18, |_| ErasureSagaSim::new(None))?;
    assert_ne!(first.to_ndjson(), other.to_ndjson());
    Ok(())
}

#[test]
fn a_deleter_reported_done_before_it_finished_is_found_and_replays() {
    let Some(failure) = first_failure(Planted::DoneBeforeDeleting) else {
        panic!("no seed among {DEFAULT_SEEDS} found Planted::DoneBeforeDeleting");
    };
    let message = failure.to_string();
    assert!(
        message.contains("the operation completed while"),
        "{message}"
    );
}

#[test]
fn a_step_that_goes_backwards_is_found_and_replays() {
    let Some(failure) = first_failure(Planted::StepBack) else {
        panic!("no seed among {DEFAULT_SEEDS} found Planted::StepBack");
    };
    let message = failure.to_string();
    assert!(
        message.contains("the operation went back from pending to none"),
        "{message}"
    );
}

#[test]
fn the_golden_seed_matches_the_trace_the_model_accepts() -> Result<(), SimFailure> {
    let golden = include_str!("../../../../models/ErasureSaga/traces/sim_seed47.ndjson");
    let trace = run_seed(&quiet(), GOLDEN_SEED, |_| ErasureSagaSim::new(None))?;
    assert_eq!(trace.to_ndjson(), golden);
    Ok(())
}
