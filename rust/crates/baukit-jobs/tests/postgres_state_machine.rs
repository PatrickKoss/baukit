//! The jobs lifecycle as a proptest state machine on PostgreSQL.
//!
//! A reference model of `job_outbox` runs beside the real `PostgresJobStore`.
//! `LIVE` jobs sit in the queue at once and three runner slots act on them:
//! two share worker id `w1`, one is `w2`, the slots of `models/JobLease`.
//! Transitions are claim, complete, fail, renew, release, a clock tick of a second or a
//! minute (a minute passes every lease), and a cancel or a requeue of any job. A slot that
//! never acts on its lease stalls. A terminal job is replaced by a new one, up
//! to `JOBS` per case. The first case is a fixed sequence in which an earlier
//! attempt completes too late, the others are random. After every step each
//! call's result and every row's status, attempts, claims and cancel flag must match
//! the model. A failure of a random case shrinks to the shortest transition
//! sequence that still diverges.
//!
//! With `--features trace-validation` and `BAUKIT_TRACE_DIR` set, each case
//! writes `JobLease/postgres_state_machine-<case>.ndjson`: its trace file
//! merged with its rows of `baukit_trace_events`. `models/trace-check.sh`
//! checks each job's events in it against the model.
use std::{
    cell::Cell,
    error::Error,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use baukit_jobs::{
    FailureDisposition, JobLease, JobStore as _, NewJob, PostgresJobStore, ReleaseReason,
};
use jiff::{SignedDuration, Timestamp};
use proptest::{
    prelude::*,
    test_runner::{Config, RngAlgorithm, TestCaseError, TestError, TestRng, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use serde_json::json;
use sqlx::PgPool;
use tokio::runtime::Runtime;
use uuid::Uuid;

const WORKERS: [&str; 3] = ["w1", "w1", "w2"];
const KIND: &str = "machine.job";
const SLOTS: usize = WORKERS.len();
const MAX_ATTEMPTS: u32 = 3;
const LIVE: usize = 4;
const JOBS: usize = 16;
const STEPS: usize = 120;
const CASES: u32 = 8;
const LEASE_MS: i64 = 30_000;
const LEASE: Duration = Duration::from_secs(30);
const SECOND_MS: i64 = 1_000;
const MINUTE_MS: i64 = 60_000;
/// Model times are milliseconds after this instant; `created_at` orders jobs inside its first second.
const EPOCH_SECONDS: i64 = 1_900_000_000;
const START_MS: i64 = 1_000;
/// Slot 0 completes a job that slot 1 claimed after it, under the same worker id.
const COMPLETION_BY_AN_EARLIER_ATTEMPT: [Transition; 4] = [
    Transition::Claim(0),
    Transition::Tick(MINUTE_MS),
    Transition::Claim(1),
    Transition::Complete(0),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl Status {
    const fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    const fn terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug)]
struct Job {
    status: Status,
    attempts: u32,
    claims: u64,
    run_after: i64,
    locked_by: Option<&'static str>,
    locked_until: i64,
    cancel_requested: bool,
}

impl Job {
    const fn new(now: i64) -> Self {
        Self {
            status: Status::Pending,
            attempts: 0,
            claims: 0,
            run_after: now,
            locked_by: None,
            locked_until: 0,
            cancel_requested: false,
        }
    }

    const fn release(&mut self, status: Status) {
        self.status = status;
        self.locked_by = None;
        self.cancel_requested = false;
    }

    fn owned_by(&self, worker: &str, claim: u64, now: i64) -> bool {
        self.status == Status::Running
            && self.locked_by == Some(worker)
            && self.locked_until > now
            && self.claims == claim
    }
}

#[derive(Clone, Copy, Debug)]
struct Lease {
    job: usize,
    claim: u64,
}

/// What the store must answer for the step the model just took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Nothing,
    Claimed(Option<usize>),
    Completed(bool),
    Extended(bool),
    Released(Option<FailureDisposition>),
    Cancellation {
        requested: bool,
        cancelled: Option<(usize, bool)>,
    },
    Requeued(bool),
}

#[derive(Clone, Debug)]
struct Model {
    now: i64,
    jobs: Vec<Job>,
    slots: [Option<Lease>; SLOTS],
    expected: Expected,
}

#[derive(Clone, Copy, Debug)]
enum Transition {
    Claim(usize),
    Complete(usize),
    Fail { slot: usize, retryable: bool },
    Tick(i64),
    Cancel(usize),
    Extend(usize),
    Release { slot: usize, reason: ReleaseReason },
    Requeue(usize),
}

impl Model {
    fn start() -> Self {
        let mut model = Self {
            now: START_MS,
            jobs: Vec::new(),
            slots: [None; SLOTS],
            expected: Expected::Nothing,
        };
        model.refill();
        model
    }

    fn refill(&mut self) {
        while self.jobs.len() < JOBS
            && self
                .jobs
                .iter()
                .filter(|job| !job.status.terminal())
                .count()
                < LIVE
        {
            self.jobs.push(Job::new(self.now));
        }
    }

    fn sweep_expired(&mut self) {
        let now = self.now;
        for job in &mut self.jobs {
            if job.status != Status::Running || job.locked_until > now {
                continue;
            }
            if job.cancel_requested {
                job.release(Status::Cancelled);
            } else if job.attempts >= MAX_ATTEMPTS {
                job.release(Status::Failed);
            }
        }
    }

    fn next_candidate(&self) -> Option<usize> {
        let now = self.now;
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| {
                job.attempts < MAX_ATTEMPTS
                    && !job.cancel_requested
                    && match job.status {
                        Status::Pending => job.run_after <= now,
                        Status::Running => job.locked_until <= now,
                        Status::Succeeded | Status::Failed | Status::Cancelled => false,
                    }
            })
            .min_by_key(|(index, job)| (job.run_after, *index))
            .map(|(index, _)| index)
    }

    fn claim(&mut self, slot: usize) -> Expected {
        if self.slots.get(slot).copied().flatten().is_some() {
            return Expected::Nothing;
        }
        self.sweep_expired();
        let now = self.now;
        let worker = WORKERS.get(slot).copied();
        let Some((index, worker)) = self.next_candidate().zip(worker) else {
            return Expected::Claimed(None);
        };
        let Some(job) = self.jobs.get_mut(index) else {
            return Expected::Claimed(None);
        };
        job.status = Status::Running;
        job.attempts += 1;
        job.claims += 1;
        job.locked_by = Some(worker);
        job.locked_until = now + LEASE_MS;
        let claim = job.claims;
        if let Some(held) = self.slots.get_mut(slot) {
            *held = Some(Lease { job: index, claim });
        }
        Expected::Claimed(Some(index))
    }

    fn take_lease(&mut self, slot: usize) -> Option<(Lease, &'static str)> {
        let lease = self.slots.get_mut(slot)?.take()?;
        Some((lease, WORKERS.get(slot).copied()?))
    }

    fn complete(&mut self, slot: usize) -> Expected {
        let now = self.now;
        let Some((lease, worker)) = self.take_lease(slot) else {
            return Expected::Nothing;
        };
        let Some(job) = self.jobs.get_mut(lease.job) else {
            return Expected::Nothing;
        };
        let owned = job.owned_by(worker, lease.claim, now) && !job.cancel_requested;
        if owned {
            job.release(Status::Succeeded);
        }
        Expected::Completed(owned)
    }

    /// A refused renewal ends the attempt, like the runner does.
    fn extend(&mut self, slot: usize) -> Expected {
        let now = self.now;
        let held = self.slots.get_mut(slot).zip(WORKERS.get(slot));
        let Some((held, worker)) = held else {
            return Expected::Nothing;
        };
        let Some(lease) = *held else {
            return Expected::Nothing;
        };
        let Some(job) = self.jobs.get_mut(lease.job) else {
            return Expected::Nothing;
        };
        let owned = job.owned_by(worker, lease.claim, now);
        if owned {
            job.locked_until = now + LEASE_MS;
        } else {
            *held = None;
        }
        Expected::Extended(owned)
    }

    fn fail(&mut self, slot: usize, retryable: bool) -> Expected {
        let now = self.now;
        let Some((lease, worker)) = self.take_lease(slot) else {
            return Expected::Nothing;
        };
        let Some(job) = self.jobs.get_mut(lease.job) else {
            return Expected::Nothing;
        };
        if !job.owned_by(worker, lease.claim, now) {
            return Expected::Released(None);
        }
        if retryable && job.cancel_requested {
            return Expected::Released(None);
        }
        if retryable && job.attempts < MAX_ATTEMPTS {
            job.release(Status::Pending);
            job.run_after = now;
            Expected::Released(Some(FailureDisposition::Retry))
        } else {
            job.release(Status::Failed);
            Expected::Released(Some(FailureDisposition::Failed))
        }
    }

    fn give_back(&mut self, slot: usize, reason: ReleaseReason) -> Expected {
        let now = self.now;
        let Some((lease, worker)) = self.take_lease(slot) else {
            return Expected::Nothing;
        };
        let Some(job) = self.jobs.get_mut(lease.job) else {
            return Expected::Nothing;
        };
        if !job.owned_by(worker, lease.claim, now) || job.cancel_requested {
            return Expected::Released(None);
        }
        if reason != ReleaseReason::DeferredPastCap {
            job.attempts -= 1;
        } else if job.attempts >= MAX_ATTEMPTS {
            job.release(Status::Failed);
            return Expected::Released(Some(FailureDisposition::Failed));
        }
        job.release(Status::Pending);
        job.run_after = now;
        Expected::Released(Some(FailureDisposition::Retry))
    }

    fn request_cancellation(&mut self, index: usize) -> bool {
        let Some(job) = self.jobs.get_mut(index) else {
            return false;
        };
        match job.status {
            Status::Pending => {
                job.release(Status::Cancelled);
                true
            }
            Status::Running => {
                job.cancel_requested = true;
                true
            }
            Status::Succeeded | Status::Failed | Status::Cancelled => false,
        }
    }

    fn cancel(&mut self, pick: usize) -> Expected {
        let now = self.now;
        let index = pick % self.jobs.len().max(1);
        let requested = self.request_cancellation(index);
        if !self.jobs.get(index).is_some_and(|job| job.cancel_requested) {
            return Expected::Cancellation {
                requested,
                cancelled: None,
            };
        }
        let holder = self
            .slots
            .iter()
            .position(|held| held.is_some_and(|lease| lease.job == index));
        let cancelled = holder.and_then(|slot| {
            let (lease, worker) = self.take_lease(slot)?;
            let job = self.jobs.get_mut(index)?;
            let owned = job.owned_by(worker, lease.claim, now);
            if owned {
                job.release(Status::Cancelled);
            }
            Some((slot, owned))
        });
        Expected::Cancellation {
            requested,
            cancelled,
        }
    }

    fn requeue(&mut self, pick: usize) -> Expected {
        let now = self.now;
        let index = pick % self.jobs.len().max(1);
        let failed = self
            .jobs
            .get_mut(index)
            .filter(|job| job.status == Status::Failed);
        let Some(job) = failed else {
            return Expected::Requeued(false);
        };
        job.release(Status::Pending);
        job.attempts = 0;
        job.run_after = now;
        Expected::Requeued(true)
    }
}

fn release_reason() -> impl Strategy<Value = ReleaseReason> {
    prop_oneof![
        Just(ReleaseReason::Shutdown),
        Just(ReleaseReason::Deferred),
        Just(ReleaseReason::DeferredPastCap),
    ]
}

struct JobMachine;

impl ReferenceStateMachine for JobMachine {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model::start()).boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        prop_oneof![
            2 => (0..SLOTS).prop_map(Transition::Claim),
            2 => (0..SLOTS).prop_map(Transition::Complete),
            1 => (0..SLOTS, any::<bool>())
                .prop_map(|(slot, retryable)| Transition::Fail { slot, retryable }),
            1 => Just(Transition::Tick(MINUTE_MS)),
            1 => (0..JOBS).prop_map(Transition::Cancel),
            1 => Just(Transition::Tick(SECOND_MS)),
            1 => (0..SLOTS).prop_map(Transition::Extend),
            1 => (0..SLOTS, release_reason())
                .prop_map(|(slot, reason)| Transition::Release { slot, reason }),
            1 => (0..JOBS).prop_map(Transition::Requeue),
        ]
        .boxed()
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        model.refill();
        model.expected = match *transition {
            Transition::Claim(slot) => model.claim(slot),
            Transition::Complete(slot) => model.complete(slot),
            Transition::Fail { slot, retryable } => model.fail(slot, retryable),
            Transition::Tick(by) => {
                model.now += by;
                Expected::Nothing
            }
            Transition::Cancel(pick) => model.cancel(pick),
            Transition::Extend(slot) => model.extend(slot),
            Transition::Release { slot, reason } => model.give_back(slot, reason),
            Transition::Requeue(pick) => model.requeue(pick),
        };
        model
    }
}

/// The store side of one case: the lease each slot holds and the job ids in enqueue order.
struct System {
    store: PostgresJobStore,
    slots: [Option<JobLease>; SLOTS],
    ids: Vec<Uuid>,
}

/// P-10: a job only reaches `succeeded` through a completion by its latest attempt.
/// Guards: baukit_jobs::store::lease::finish_on
/// Mutant: crates/baukit-jobs/src/store/lease.rs: `owned_lease_predicate!("$5")` -> `owned_lease_predicate!("GREATEST($5, claims)")`
#[test]
#[ignore = "requires Docker; mandatory in the full local gate"]
fn succeeded_jobs_were_completed_by_their_latest_attempt() -> Result<(), Box<dyn Error>> {
    let runtime = Runtime::new()?;
    let _context = runtime.enter();
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = runtime.block_on(baukit_test::start_postgres_with_migrations(migrations))?;
    let pool = runtime.block_on(PgPool::connect(fixture.connection_url()))?;
    runtime
        .block_on(run_case(
            &pool,
            0,
            Model::start(),
            &COMPLETION_BY_AN_EARLIER_ATTEMPT,
            None,
        ))
        .map_err(|error| error.to_string())?;
    let case = Cell::new(0_u64);
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::deterministic_rng(RngAlgorithm::ChaCha),
    );
    let outcome = runner.run(
        &JobMachine::sequential_strategy(1..=STEPS),
        |(model, transitions, seen)| {
            case.set(case.get() + 1);
            runtime.block_on(run_case(&pool, case.get(), model, &transitions, seen))
        },
    );
    runtime.block_on(pool.close());
    drop(fixture);
    match outcome {
        Ok(()) => {
            baukit_test::assertions::check();
            Ok(())
        }
        Err(TestError::Fail(reason, (_, transitions, _))) => {
            Err(format!("{reason}\nminimal sequence: {transitions:?}").into())
        }
        Err(error) => Err(error.to_string().into()),
    }
}

async fn run_case(
    pool: &PgPool,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<Arc<AtomicUsize>>,
) -> Result<(), TestCaseError> {
    sqlx::query("DELETE FROM job_outbox")
        .execute(pool)
        .await
        .map_err(fail)?;
    let mut system = System {
        store: traced_store(pool, case).map_err(fail)?,
        slots: [const { None }; SLOTS],
        ids: Vec::new(),
    };
    for (step, transition) in transitions.iter().enumerate() {
        if let Some(seen) = &seen {
            seen.fetch_add(1, Ordering::SeqCst);
        }
        model = JobMachine::apply(model, transition);
        let checked = match apply(&mut system, &model, *transition).await {
            Ok(()) => assert_rows(pool, &system.ids, &model).await,
            Err(error) => Err(error),
        };
        checked.map_err(|error| fail(format!("step {step} {transition:?}: {error}")))?;
    }
    finish_trace(pool, &system.store).await.map_err(fail)
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

fn at(ms: i64) -> Result<Timestamp, Box<dyn Error>> {
    Ok(Timestamp::from_second(EPOCH_SECONDS)?.checked_add(SignedDuration::from_millis(ms))?)
}

async fn apply(
    system: &mut System,
    model: &Model,
    transition: Transition,
) -> Result<(), Box<dyn Error>> {
    enqueue_to(system, model).await?;
    let now = at(model.now)?;
    let found = match transition {
        Transition::Claim(slot) => claim(system, slot, now).await?,
        Transition::Complete(slot) => match take(system, slot) {
            Some(lease) => Expected::Completed(system.store.complete(&lease, now).await?),
            None => Expected::Nothing,
        },
        Transition::Fail { slot, retryable } => match take(system, slot) {
            Some(lease) => Expected::Released(
                system
                    .store
                    .record_failure(&lease, retryable, now, "failed", now)
                    .await?,
            ),
            None => Expected::Nothing,
        },
        Transition::Tick(_) => Expected::Nothing,
        Transition::Cancel(pick) => cancel(system, pick, now).await?,
        Transition::Extend(slot) => match take(system, slot) {
            Some(lease) => {
                let owned = system.store.heartbeat(&lease, LEASE, now).await?;
                if let Some(held) = system.slots.get_mut(slot) {
                    *held = owned.then_some(lease);
                }
                Expected::Extended(owned)
            }
            None => Expected::Nothing,
        },
        Transition::Release { slot, reason } => match take(system, slot) {
            Some(lease) => {
                Expected::Released(system.store.release(&lease, now, reason, now).await?)
            }
            None => Expected::Nothing,
        },
        Transition::Requeue(pick) => {
            let index = pick % system.ids.len().max(1);
            let job = *system.ids.get(index).ok_or("no jobs")?;
            let requeued = system.store.requeue_failed_at(KIND, &[job], now).await?;
            Expected::Requeued(requeued == [job])
        }
    };
    if found != model.expected {
        return Err(format!("store answered {found:?}, model {:?}", model.expected).into());
    }
    Ok(())
}

/// Enqueues the jobs the model added, in its order, with its run times.
async fn enqueue_to(system: &mut System, model: &Model) -> Result<(), Box<dyn Error>> {
    while let Some(job) = model.jobs.get(system.ids.len()) {
        let order = SignedDuration::from_micros(i64::try_from(system.ids.len())?);
        let mut new = NewJob::new(KIND, json!({}), MAX_ATTEMPTS).run_after(at(job.run_after)?);
        new.created_at = Timestamp::from_second(EPOCH_SECONDS)?.checked_add(order)?;
        system.ids.push(system.store.enqueue(new).await?.job.id);
    }
    Ok(())
}

fn take(system: &mut System, slot: usize) -> Option<JobLease> {
    system.slots.get_mut(slot)?.take()
}

async fn claim(
    system: &mut System,
    slot: usize,
    now: Timestamp,
) -> Result<Expected, Box<dyn Error>> {
    let worker = WORKERS.get(slot).copied().ok_or("slot out of range")?;
    let held = system.slots.get_mut(slot).ok_or("slot out of range")?;
    if held.is_some() {
        return Ok(Expected::Nothing);
    }
    let Some(claimed) = system.store.claim(worker, &[KIND], now, LEASE).await? else {
        return Ok(Expected::Claimed(None));
    };
    *held = Some(JobLease::of(&claimed, worker));
    let index = system.ids.iter().position(|id| *id == claimed.id);
    Ok(Expected::Claimed(Some(
        index.ok_or("claimed an unknown job")?,
    )))
}

async fn cancel(
    system: &mut System,
    pick: usize,
    now: Timestamp,
) -> Result<Expected, Box<dyn Error>> {
    let index = pick % system.ids.len().max(1);
    let job = *system.ids.get(index).ok_or("no jobs")?;
    let requested = system.store.request_cancellation(job, now).await?;
    if !system.store.cancellation_requested(job).await? {
        return Ok(Expected::Cancellation {
            requested,
            cancelled: None,
        });
    }
    let holder = system
        .slots
        .iter()
        .position(|held| held.as_ref().is_some_and(|lease| lease.job_id == job));
    let cancelled = match holder.and_then(|slot| Some((slot, take(system, slot)?))) {
        Some((slot, lease)) => Some((slot, system.store.cancel(&lease, now).await?)),
        None => None,
    };
    Ok(Expected::Cancellation {
        requested,
        cancelled,
    })
}

async fn assert_rows(pool: &PgPool, ids: &[Uuid], model: &Model) -> Result<(), Box<dyn Error>> {
    let rows: Vec<(Uuid, String, i32, i64, bool)> = sqlx::query_as(
        "SELECT id, status, attempts, claims, cancel_requested_at IS NOT NULL FROM job_outbox",
    )
    .fetch_all(pool)
    .await?;
    if rows.len() != model.jobs.len() {
        return Err(format!("{} rows, model has {}", rows.len(), model.jobs.len()).into());
    }
    for (id, status, attempts, claims, cancel_requested) in rows {
        let index = ids
            .iter()
            .position(|known| *known == id)
            .ok_or("unknown row")?;
        let job = model.jobs.get(index).ok_or("job out of range")?;
        let found = (
            status.as_str(),
            u32::try_from(attempts)?,
            u64::try_from(claims)?,
            cancel_requested,
        );
        let expected = (
            job.status.name(),
            job.attempts,
            job.claims,
            job.cancel_requested,
        );
        if found != expected {
            return Err(format!("job {index}: row {found:?}, model {expected:?}").into());
        }
    }
    Ok(())
}

#[cfg(feature = "trace-validation")]
fn traced_store(pool: &PgPool, case: u64) -> Result<PostgresJobStore, Box<dyn Error>> {
    use baukit_trace::{SelectedTraceSink, TraceRun};
    let run = TraceRun::new("postgres_state_machine", case)?;
    Ok(PostgresJobStore::new(pool.clone()).with_trace_sink(SelectedTraceSink::from_env(run)))
}

#[cfg(not(feature = "trace-validation"))]
fn traced_store(pool: &PgPool, _case: u64) -> Result<PostgresJobStore, Box<dyn Error>> {
    Ok(PostgresJobStore::new(pool.clone()))
}

/// Merges the case's rows of `baukit_trace_events` into its trace file by `seq`.
#[cfg(feature = "trace-validation")]
async fn finish_trace(pool: &PgPool, store: &PostgresJobStore) -> Result<(), Box<dyn Error>> {
    use baukit_trace::{TRACE_DIR_ENV, TraceSink as _};
    let Some(sink) = store.trace_sink() else {
        return Ok(());
    };
    sink.finish().await?;
    let Some(process) = sink.process() else {
        return Ok(());
    };
    let Some(dir) = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty()) else {
        return Ok(());
    };
    let path = PathBuf::from(dir)
        .join("JobLease")
        .join(format!("{process}.ndjson"));
    let mut lines: Vec<(u64, String)> = sqlx::query_as::<_, (i64, String)>(
        "SELECT seq, line FROM baukit_trace_events WHERE process = $1",
    )
    .bind(&process)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(seq, line)| Ok::<_, std::num::TryFromIntError>((u64::try_from(seq)?, line)))
    .collect::<Result<_, _>>()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            for line in text.lines() {
                let value: serde_json::Value = serde_json::from_str(line)?;
                let seq = value
                    .get("seq")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or("line without seq")?;
                lines.push((seq, line.to_owned()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Err(error) => return Err(error.into()),
    }
    lines.sort_by_key(|(seq, _)| *seq);
    let merged: String = lines.into_iter().map(|(_, line)| line + "\n").collect();
    std::fs::write(&path, merged)?;
    Ok(())
}

#[cfg(not(feature = "trace-validation"))]
fn finish_trace(
    _pool: &PgPool,
    _store: &PostgresJobStore,
) -> std::future::Ready<Result<(), Box<dyn Error>>> {
    std::future::ready(Ok(()))
}
