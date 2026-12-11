#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! SuiteInbox as a proptest state machine on PostgreSQL.
//!
//! The hub sends events `e1` (revision 1) and `e2` (revision 2) to
//! `PostgresPlatformInbox::receive` from two workers. A request with no
//! stored receipt waits in `prepare`, so the next steps may commit it, drop it
//! (`Cancel`) or let the other worker race it. The reference model holds the
//! stored receipts with their hashes and the product revision, and predicts
//! each answer: a stored receipt with the same hash is a duplicate, with
//! another hash a conflict, and a commit without one stores it and applies
//! the event. Purges drop every receipt. The revision-guarded handler only
//! raises the product revision, so it must equal the highest applied one. A
//! failure shrinks to the shortest diverging sequence.
//!
//! With `BAUKIT_TRACE_DIR` set, every case that records events writes
//! `SuiteInbox/inbox_model-<case>.ndjson` for `models/trace-check.sh`.
use std::{cell::Cell, error::Error, path::Path, time::Duration};

use baukit_suite::platform::{hub_stand_in::InboxSendTrace, *};
use baukit_trace::{SelectedTraceSink, TRACE_DIR_ENV, TraceRun, database::database_trace_lines};
use jiff::{SignedDuration, Timestamp};
use proptest::{
    prelude::*,
    test_runner::{Config, TestCaseError, TestError as RunError, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use sqlx::PgPool;
use tokio::{sync::oneshot, task::JoinHandle};

type TestError = Box<dyn Error + Send + Sync>;
type Receipt = Result<ReceiptOutcome, PlatformError>;

const MODEL: &str = "SuiteInbox";
const WORKERS: [&str; 2] = ["w1", "w2"];
const CASES: u32 = 24;
const STEPS: usize = 30;
const TAMPERED: [u8; 32] = [0xff; 32];
const PURGE_BATCH: u32 = 100;
const LINE_WAIT: Duration = Duration::from_millis(10);
const LINE_WAIT_ROUNDS: u32 = 500;

#[derive(Clone, Copy, Debug)]
enum Transition {
    Send {
        worker: usize,
        event: usize,
        tampered: bool,
    },
    Commit(usize),
    Cancel(usize),
    Purge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Applied,
    Duplicate,
    Conflict,
    Waiting,
}

#[derive(Clone, Debug, Default)]
struct Model {
    /// The stored receipt per event: whether its hash is the tampered one.
    receipts: [Option<bool>; 2],
    acked: [bool; 2],
    in_flight: [Option<(usize, bool)>; 2],
    revision: i64,
    answer: Option<Answer>,
    /// Lines `baukit_trace_events` holds after the step.
    lines: usize,
}

impl Model {
    fn stored(&self, event: usize, tampered: bool) -> Option<Answer> {
        let stored = self.receipts.get(event).copied().flatten()?;
        Some(if stored == tampered {
            Answer::Duplicate
        } else {
            Answer::Conflict
        })
    }

    fn answered(&mut self, event: usize, tampered: bool, answer: Answer) {
        if !tampered
            && matches!(answer, Answer::Applied | Answer::Duplicate)
            && let Some(acked) = self.acked.get_mut(event)
        {
            *acked = true;
        }
        self.answer = Some(answer);
    }
}

const fn revision(event: usize) -> i64 {
    if event == 0 { 1 } else { 2 }
}

struct Inbox;

impl ReferenceStateMachine for Inbox {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model::default()).boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        prop_oneof![
            4 => (0..2_usize, 0..2_usize, prop::bool::weighted(0.3))
                .prop_map(|(worker, event, tampered)| Transition::Send { worker, event, tampered }),
            3 => (0..2_usize).prop_map(Transition::Commit),
            1 => (0..2_usize).prop_map(Transition::Cancel),
            1 => Just(Transition::Purge),
        ]
        .boxed()
    }

    fn preconditions(model: &Model, transition: &Transition) -> bool {
        let busy = |worker: &usize| model.in_flight.get(*worker).is_some_and(Option::is_some);
        match transition {
            Transition::Send {
                worker,
                event,
                tampered,
            } => !busy(worker) && (!tampered || model.acked.get(*event).copied().unwrap_or(false)),
            Transition::Commit(worker) | Transition::Cancel(worker) => busy(worker),
            Transition::Purge => true,
        }
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        model.answer = None;
        match *transition {
            Transition::Send {
                worker,
                event,
                tampered,
            } => {
                model.lines += 2;
                match model.stored(event, tampered) {
                    Some(answer) => model.answered(event, tampered, answer),
                    None => {
                        if let Some(slot) = model.in_flight.get_mut(worker) {
                            *slot = Some((event, tampered));
                        }
                        model.answer = Some(Answer::Waiting);
                    }
                }
            }
            Transition::Commit(worker) => {
                model.lines += 1;
                let flight = model.in_flight.get_mut(worker).and_then(Option::take);
                if let Some((event, tampered)) = flight {
                    let answer = model.stored(event, tampered).unwrap_or(Answer::Applied);
                    if answer == Answer::Applied {
                        if let Some(receipt) = model.receipts.get_mut(event) {
                            *receipt = Some(tampered);
                        }
                        model.revision = model.revision.max(revision(event));
                    }
                    model.answered(event, tampered, answer);
                }
            }
            Transition::Cancel(worker) => {
                model.lines += 1;
                if let Some(slot) = model.in_flight.get_mut(worker) {
                    *slot = None;
                }
            }
            Transition::Purge => {
                model.lines += model.receipts.iter().flatten().count();
                model.receipts = [None; 2];
            }
        }
        model
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn suite_inbox_matches_the_model() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    sqlx::raw_sql(
        "CREATE SEQUENCE baukit_trace_seq;
         CREATE TABLE product_state (seed bigint PRIMARY KEY, rev bigint NOT NULL)",
    )
    .execute(&pool)
    .await?;
    let scratch = tempfile::tempdir()?;
    let handle = tokio::runtime::Handle::current();
    let dir = scratch.path().to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        let case = Cell::new(0_u64);
        let mut runner = TestRunner::new(Config {
            cases: CASES,
            failure_persistence: None,
            ..Config::default()
        });
        runner
            .run(
                &Inbox::sequential_strategy(1..=STEPS),
                |(model, transitions, seen)| {
                    case.set(case.get() + 1);
                    handle.block_on(run_case(&pool, &dir, case.get(), model, &transitions, seen))
                },
            )
            .map_err(|error| match error {
                RunError::Fail(reason, (_, transitions, _)) => {
                    format!("{reason}\nminimal sequence: {transitions:?}")
                }
                RunError::Abort(reason) => reason.to_string(),
            })
    })
    .await?;
    outcome.map_err(Into::into)
}

async fn run_case(
    pool: &PgPool,
    dir: &Path,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
) -> Result<(), TestCaseError> {
    let mut driver = Driver::new(pool, dir, case).await.map_err(fail)?;
    let mut steps = transitions.to_vec();
    for worker in 0..WORKERS.len() {
        steps.push(Transition::Commit(worker));
    }
    for (step, transition) in steps.iter().enumerate() {
        if step < transitions.len()
            && let Some(seen) = &seen
        {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        if step >= transitions.len() && !Inbox::preconditions(&model, transition) {
            continue;
        }
        model = Inbox::apply(model, transition);
        driver
            .step(*transition, &model)
            .await
            .map_err(|error| fail(format!("step {step} {transition:?}: {error}")))?;
    }
    driver.export().await.map_err(fail)
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

struct InFlight {
    gate: oneshot::Sender<()>,
    task: JoinHandle<Receipt>,
}

struct Driver<'a> {
    pool: &'a PgPool,
    case: u64,
    hub: InboxSendTrace,
    inbox: std::sync::Arc<PostgresPlatformInbox>,
    events: [PlatformEvent; 2],
    workers: [Option<InFlight>; 2],
}

impl<'a> Driver<'a> {
    async fn new(pool: &'a PgPool, dir: &Path, case: u64) -> Result<Self, TestError> {
        sqlx::query("INSERT INTO product_state(seed, rev) VALUES($1, 0)")
            .bind(i64::try_from(case)?)
            .execute(pool)
            .await?;
        sqlx::raw_sql(
            "DELETE FROM platform_inbound_receipts; DROP TABLE IF EXISTS baukit_trace_events",
        )
        .execute(pool)
        .await?;
        let sink = |name: &str| -> Result<SelectedTraceSink, TestError> {
            Ok(SelectedTraceSink::from_dir(
                Some(dir.as_os_str()),
                TraceRun::new(&format!("inbox_model_{name}"), case)?,
            ))
        };
        let inbox = PostgresPlatformInbox::new(pool.clone())
            .with_trace(SuiteInboxTrace::from_sink(sink("inbox")?));
        Ok(Self {
            pool,
            case,
            hub: InboxSendTrace::from_sink(sink("hub")?),
            inbox: std::sync::Arc::new(inbox),
            events: [decode(case, 0)?, decode(case, 1)?],
            workers: [None, None],
        })
    }

    async fn step(&mut self, transition: Transition, model: &Model) -> Result<(), TestError> {
        let answer = match transition {
            Transition::Send {
                worker,
                event,
                tampered,
            } => Some(self.send(worker, event, tampered).await?),
            Transition::Commit(worker) => Some(self.commit(worker).await?),
            Transition::Cancel(worker) => {
                if let Some(flight) = self.workers.get_mut(worker).and_then(Option::take) {
                    flight.task.abort();
                    let _ = flight.task.await;
                }
                None
            }
            Transition::Purge => {
                self.inbox
                    .purge_received_before(
                        Timestamp::now() + SignedDuration::from_hours(1),
                        PURGE_BATCH,
                    )
                    .await?;
                None
            }
        };
        if answer != model.answer {
            return Err(format!("answer {answer:?}, model {:?}", model.answer).into());
        }
        let revision: i64 = sqlx::query_scalar("SELECT rev FROM product_state WHERE seed=$1")
            .bind(i64::try_from(self.case)?)
            .fetch_one(self.pool)
            .await?;
        if revision != model.revision {
            return Err(format!("revision {revision}, model {}", model.revision).into());
        }
        self.wait_for_lines(model.lines).await
    }

    async fn send(
        &mut self,
        worker: usize,
        event: usize,
        tampered: bool,
    ) -> Result<Answer, TestError> {
        let w = WORKERS.get(worker).ok_or("no such worker")?;
        let platform_event = self.events.get(event).ok_or("no such event")?;
        self.hub
            .send(
                self.pool,
                w,
                &event_id(self.case, event),
                u32::try_from(revision(event))?,
                tampered,
            )
            .await?;
        let hash = if tampered { TAMPERED } else { good_hash(event) };
        let (arrived_tx, arrived) = oneshot::channel();
        let (gate, gate_rx) = oneshot::channel();
        let handler = GatedHandler {
            arrived: std::sync::Mutex::new(Some(arrived_tx)),
            gate: tokio::sync::Mutex::new(Some(gate_rx)),
            seed: i64::try_from(self.case)?,
        };
        let inbox = std::sync::Arc::clone(&self.inbox);
        let platform_event = platform_event.clone().with_trace_delivery(w);
        let mut task =
            tokio::spawn(async move { inbox.receive(&platform_event, hash, &handler).await });
        tokio::select! {
            biased;
            Ok(()) = arrived => {
                if let Some(slot) = self.workers.get_mut(worker) {
                    *slot = Some(InFlight { gate, task });
                }
                Ok(Answer::Waiting)
            }
            receipt = &mut task => answer(receipt?),
        }
    }

    async fn commit(&mut self, worker: usize) -> Result<Answer, TestError> {
        let flight = self
            .workers
            .get_mut(worker)
            .and_then(Option::take)
            .ok_or("no request in flight")?;
        let _ = flight.gate.send(());
        answer(flight.task.await?)
    }

    /// A dropped request logs `Cancel` from a spawned task, so the next step waits for it.
    async fn wait_for_lines(&self, expected: usize) -> Result<(), TestError> {
        for _ in 0..LINE_WAIT_ROUNDS {
            let lines = database_trace_lines(self.pool).await?.len();
            if lines == expected {
                return Ok(());
            }
            if lines > expected {
                return Err(format!("{lines} trace lines, model {expected}").into());
            }
            tokio::time::sleep(LINE_WAIT).await;
        }
        Err(format!("fewer than {expected} trace lines").into())
    }

    async fn export(&self) -> Result<(), TestError> {
        let Some(out) = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty()) else {
            return Ok(());
        };
        let lines = database_trace_lines(self.pool).await?;
        if lines.is_empty() {
            return Ok(());
        }
        let path = TraceRun::new("inbox_model", self.case)?.file_path(Path::new(&out), MODEL);
        std::fs::create_dir_all(path.parent().ok_or("trace path")?)?;
        std::fs::write(path, lines.join("\n") + "\n")?;
        Ok(())
    }
}

fn answer(receipt: Receipt) -> Result<Answer, TestError> {
    match receipt {
        Ok(ReceiptOutcome::Applied) => Ok(Answer::Applied),
        Ok(ReceiptOutcome::Duplicate) => Ok(Answer::Duplicate),
        Err(PlatformError::EventIdConflict) => Ok(Answer::Conflict),
        Err(error) => Err(error.to_string().into()),
    }
}

fn event_id(case: u64, event: usize) -> String {
    format!("model-{case}-e{}", event + 1)
}

fn good_hash(event: usize) -> [u8; 32] {
    [u8::try_from(event + 1).unwrap_or(u8::MAX); 32]
}

fn decode(case: u64, event: usize) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": event_id(case, event),
        "type": "schluesselbund.family.membership_changed",
        "userId": "suite-test|alice",
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": "schluesselbund",
        "schemaVersion": 1,
        "payload": {
            "familyId": "0195f0e0-0000-7000-8000-000000000001",
            "suiteSubject": "suite-test|alice",
            "status": "active",
            "familyRole": "member",
            "revision": revision(event)
        }
    });
    Ok(PlatformEventDecoder::new("schluesselbund".into(), None)?
        .decode(&serde_json::to_vec(&body)?, "2027-01-15T08:00:00Z".parse()?)?)
}

/// `prepare` signals its arrival and waits; `handle` only raises the revision.
struct GatedHandler {
    arrived: std::sync::Mutex<Option<oneshot::Sender<()>>>,
    gate: tokio::sync::Mutex<Option<oneshot::Receiver<()>>>,
    seed: i64,
}

impl PlatformEventHandler for GatedHandler {
    type Prepared = Unprepared;
    async fn prepare(&self, _: &PlatformEvent) -> Result<Option<Unprepared>, PlatformError> {
        let arrived = self
            .arrived
            .lock()
            .map_err(|_| PlatformError::Unavailable)?
            .take();
        if let Some(arrived) = arrived {
            let _ = arrived.send(());
        }
        if let Some(gate) = self.gate.lock().await.take() {
            gate.await.map_err(|_| PlatformError::Unavailable)?;
        }
        Ok(None)
    }

    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        let PlatformEventKind::FamilyMembershipChanged(changed) = event.kind() else {
            return Err(PlatformError::Invalid);
        };
        let revision = i64::try_from(changed.revision).map_err(|_| PlatformError::Invalid)?;
        let connection = context.postgres().ok_or(PlatformError::Unavailable)?;
        sqlx::query("UPDATE product_state SET rev=$2 WHERE seed=$1 AND rev<$2")
            .bind(self.seed)
            .bind(revision)
            .execute(connection)
            .await
            .map_err(|_| PlatformError::Unavailable)?;
        Ok(())
    }
}
