#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! M-05 in model shape: the SuiteInbox trace test.
//!
//! The hub sends `family.membership_changed` events `e1` (revision 1) and `e2`
//! (revision 2) to `PostgresPlatformInbox::receive`, from two workers that can
//! be in flight at once. The driver logs only the hub's `Send`, through
//! `hub_stand_in::InboxSendTrace`; the inbox logs `PreRead`, `Commit`, `Cancel`
//! and `Purge` itself into `baukit_trace_events`. Each request's `prepare`
//! waits at a gate, so the driver can hold a request between the receipt
//! pre-read and the receipt transaction, drop it there (`Cancel`), or let it
//! commit. The handler is revision-guarded: it raises `product_state.rev` only
//! to a newer revision. Receipts are purged with `purge_received_before`.
//!
//! After every step the driver compares the lines in the table with the ones
//! it expects from the answers it saw. With `BAUKIT_TRACE_DIR` set, every seed
//! writes the table to `SuiteInbox/inbox_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `SuiteInboxTrace.tla`.
use std::{
    error::Error,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use baukit_suite::platform::{hub_stand_in::InboxSendTrace, *};
use baukit_trace::{SelectedTraceSink, TRACE_DIR_ENV, TraceRun, database::database_trace_lines};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use sqlx::PgPool;
use tokio::{sync::oneshot, task::JoinHandle};

type TestError = Box<dyn Error + Send + Sync>;
type Receipt = Result<ReceiptOutcome, PlatformError>;

const MODEL: &str = "SuiteInbox";
const EVENTS: [&str; 2] = ["e1", "e2"];
const WORKERS: [&str; 2] = ["w1", "w2"];
const SEEDS: u64 = 10;
const STEPS: usize = 30;
const TAMPERED: [u8; 32] = [0xff; 32];
const PURGE_BATCH: u32 = 100;
const LINE_WAIT: Duration = Duration::from_millis(10);
const LINE_WAIT_ROUNDS: u32 = 500;

fn revision(event: usize) -> u32 {
    if event == 0 { 1 } else { 2 }
}

fn good_hash(event: usize) -> [u8; 32] {
    [u8::try_from(event + 1).unwrap_or(u8::MAX); 32]
}

fn event_id(seed: u64, event: usize) -> String {
    format!("seed-{seed}-{}", EVENTS[event])
}

fn decode(seed: u64, event: usize) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": event_id(seed, event),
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

/// `prepare` signals its arrival and waits; `handle` applies newer revisions
/// and counts the changes it made per event.
struct GatedHandler {
    arrived: Mutex<Option<oneshot::Sender<()>>>,
    gate: tokio::sync::Mutex<Option<oneshot::Receiver<()>>>,
    seed: i64,
    effects: Arc<[AtomicU32; 2]>,
    event: usize,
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
        let applied = sqlx::query("UPDATE product_state SET rev=$2 WHERE seed=$1 AND rev<$2")
            .bind(self.seed)
            .bind(revision)
            .execute(connection)
            .await
            .map_err(|_| PlatformError::Unavailable)?
            .rows_affected();
        if applied == 1 {
            self.effects[self.event].fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn suite_inbox_trace_applies_each_event_once() -> Result<(), TestError> {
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
    let out = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty());
    for seed in 1..=SEEDS {
        let lines = Machine::new(seed, scratch.path(), &pool)
            .await?
            .run()
            .await?;
        if let Some(out) = &out {
            let path = TraceRun::new("inbox_trace", seed)?.file_path(Path::new(out), MODEL);
            std::fs::create_dir_all(path.parent().ok_or("trace path")?)?;
            std::fs::write(path, lines.join("\n") + "\n")?;
        }
    }
    Ok(())
}

/// A request without a trace dir logs nothing, and the inbox answers as usual.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn suite_inbox_without_trace_logs_nothing() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let inbox = PostgresPlatformInbox::new(pool.clone()).with_trace(SuiteInboxTrace::disabled());
    let event = decode(1, 0)?.with_trace_delivery("w1");
    assert_eq!(
        inbox.receive(&event, good_hash(0), &Unhandled).await,
        Ok(ReceiptOutcome::Applied)
    );
    assert_eq!(
        inbox.receive(&event, TAMPERED, &Unhandled).await,
        Err(PlatformError::EventIdConflict)
    );
    let purged = inbox
        .purge_received_before(
            Timestamp::now() + SignedDuration::from_hours(1),
            PURGE_BATCH,
        )
        .await?;
    assert_eq!(purged, 1);
    assert!(database_trace_lines(&pool).await?.is_empty());
    Ok(())
}

struct Unhandled;

impl PlatformEventHandler for Unhandled {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct InFlight {
    event: usize,
    tampered: bool,
    gate: oneshot::Sender<()>,
    task: JoinHandle<Receipt>,
}

/// A line the driver expects the hub or the inbox to have logged.
#[derive(Debug, PartialEq, Eq)]
struct Expected {
    event: &'static str,
    w: Option<&'static str>,
    outcome: Option<&'static str>,
}

impl Expected {
    const fn line(event: &'static str, w: &'static str, outcome: Option<&'static str>) -> Self {
        Self {
            event,
            w: Some(w),
            outcome,
        }
    }

    fn parse(line: &str) -> Result<(String, Option<String>, Option<String>), TestError> {
        let value: Value = serde_json::from_str(line)?;
        let text = |v: &Value| v.as_str().map(str::to_owned);
        Ok((
            text(&value["event"]).ok_or("event")?,
            text(&value["args"]["w"]),
            text(&value["state"]["outcome"]),
        ))
    }
}

struct Machine {
    random: Random,
    seed: u64,
    pool: PgPool,
    hub: InboxSendTrace,
    inbox: Arc<PostgresPlatformInbox>,
    events: Vec<PlatformEvent>,
    effects: Arc<[AtomicU32; 2]>,
    acked: [bool; 2],
    workers: Vec<Option<InFlight>>,
    expected: Vec<Expected>,
}

impl Machine {
    async fn new(seed: u64, dir: &Path, pool: &PgPool) -> Result<Self, TestError> {
        sqlx::query("INSERT INTO product_state(seed, rev) VALUES($1, 0)")
            .bind(i64::try_from(seed)?)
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
                TraceRun::new(name, seed)?,
            ))
        };
        let inbox = PostgresPlatformInbox::new(pool.clone())
            .with_trace(SuiteInboxTrace::from_sink(sink("inbox")?));
        Ok(Self {
            random: Random(seed),
            seed,
            pool: pool.clone(),
            hub: InboxSendTrace::from_sink(sink("hub")?),
            inbox: Arc::new(inbox),
            events: vec![decode(seed, 0)?, decode(seed, 1)?],
            effects: Arc::new([AtomicU32::new(0), AtomicU32::new(0)]),
            acked: [false; 2],
            workers: WORKERS.iter().map(|_| None).collect(),
            expected: Vec::new(),
        })
    }

    /// Drives the seed and returns the trace lines from the table.
    async fn run(mut self) -> Result<Vec<String>, TestError> {
        for _ in 0..STEPS {
            let worker = self.random.below(WORKERS.len());
            match (self.workers[worker].is_some(), self.random.below(8)) {
                (_, 0) => self.purge().await?,
                (false, _) => {
                    let event = self.random.below(EVENTS.len());
                    self.send(worker, event).await?;
                }
                (true, 1) => self.cancel(worker).await?,
                (true, _) => self.commit(worker).await?,
            }
        }
        for worker in 0..WORKERS.len() {
            if self.workers[worker].is_some() {
                self.commit(worker).await?;
            }
        }
        for event in 0..EVENTS.len() {
            if !self.acked[event] {
                self.send(0, event).await?;
                if self.workers[0].is_some() {
                    self.commit(0).await?;
                }
            }
        }
        for effects in self.effects.iter() {
            assert!(
                effects.load(Ordering::SeqCst) <= 1,
                "an event changed product state twice"
            );
        }
        assert_eq!(self.state_rev().await?, 2);
        self.lines().await
    }

    async fn state_rev(&self) -> Result<i64, TestError> {
        Ok(
            sqlx::query_scalar("SELECT rev FROM product_state WHERE seed=$1")
                .bind(i64::try_from(self.seed)?)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Waits until the table holds exactly the expected lines, which the
    /// spawned `Cancel` of an aborted request needs, and returns them.
    async fn lines(&self) -> Result<Vec<String>, TestError> {
        let mut lines = Vec::new();
        for _ in 0..LINE_WAIT_ROUNDS {
            lines = database_trace_lines(&self.pool).await?;
            if lines.len() >= self.expected.len() {
                break;
            }
            tokio::time::sleep(LINE_WAIT).await;
        }
        let logged = lines
            .iter()
            .map(|line| Expected::parse(line))
            .collect::<Result<Vec<_>, _>>()?;
        let expected: Vec<_> = self
            .expected
            .iter()
            .map(|e| {
                (
                    e.event.to_owned(),
                    e.w.map(str::to_owned),
                    e.outcome.map(str::to_owned),
                )
            })
            .collect();
        assert_eq!(logged, expected, "seed {}", self.seed);
        Ok(lines)
    }

    fn answer(&mut self, event: usize, tampered: bool, receipt: Receipt) -> &'static str {
        match receipt {
            Ok(outcome) => {
                if !tampered {
                    self.acked[event] = true;
                }
                match outcome {
                    ReceiptOutcome::Applied => "applied",
                    ReceiptOutcome::Duplicate => "duplicate",
                }
            }
            Err(PlatformError::EventIdConflict) => "conflict",
            Err(_) => "error",
        }
    }

    /// The hub sends an unacked event, or resends or tampers with an acked one.
    async fn send(&mut self, worker: usize, event: usize) -> Result<(), TestError> {
        let tampered = self.acked[event] && self.random.below(3) == 0;
        let hash = if tampered { TAMPERED } else { good_hash(event) };
        let w = WORKERS[worker];
        self.hub
            .send(
                &self.pool,
                w,
                &event_id(self.seed, event),
                revision(event),
                tampered,
            )
            .await?;
        self.expected.push(Expected {
            event: "Send",
            w: Some(w),
            outcome: None,
        });
        let (arrived_tx, arrived) = oneshot::channel();
        let (gate, gate_rx) = oneshot::channel();
        let handler = GatedHandler {
            arrived: Mutex::new(Some(arrived_tx)),
            gate: tokio::sync::Mutex::new(Some(gate_rx)),
            seed: i64::try_from(self.seed)?,
            effects: Arc::clone(&self.effects),
            event,
        };
        let inbox = Arc::clone(&self.inbox);
        let platform_event = self.events[event].clone().with_trace_delivery(w);
        let mut task =
            tokio::spawn(async move { inbox.receive(&platform_event, hash, &handler).await });
        tokio::select! {
            biased;
            Ok(()) = arrived => {
                self.expected.push(Expected::line("PreRead", w, Some("prepared")));
                self.workers[worker] = Some(InFlight { event, tampered, gate, task });
            }
            receipt = &mut task => {
                let outcome = self.answer(event, tampered, receipt?);
                self.expected.push(Expected::line("PreRead", w, Some(outcome)));
            }
        }
        self.lines().await?;
        Ok(())
    }

    async fn commit(&mut self, worker: usize) -> Result<(), TestError> {
        let Some(flight) = self.workers[worker].take() else {
            return Ok(());
        };
        let _ = flight.gate.send(());
        let receipt = flight.task.await?;
        let outcome = self.answer(flight.event, flight.tampered, receipt);
        self.expected
            .push(Expected::line("Commit", WORKERS[worker], Some(outcome)));
        self.lines().await?;
        Ok(())
    }

    /// The request is dropped while `prepare` waits: the inbox logs `Cancel`.
    async fn cancel(&mut self, worker: usize) -> Result<(), TestError> {
        let Some(flight) = self.workers[worker].take() else {
            return Ok(());
        };
        flight.task.abort();
        let _ = flight.task.await;
        self.expected
            .push(Expected::line("Cancel", WORKERS[worker], None));
        self.lines().await?;
        Ok(())
    }

    async fn purge(&mut self) -> Result<(), TestError> {
        let stored: Vec<String> = sqlx::query_scalar(
            "SELECT event_id FROM platform_inbound_receipts ORDER BY received_at, event_id",
        )
        .fetch_all(&self.pool)
        .await?;
        let cutoff = Timestamp::now() + SignedDuration::from_hours(1);
        let purged = self
            .inbox
            .purge_received_before(cutoff, PURGE_BATCH)
            .await?;
        assert_eq!(purged, u64::try_from(stored.len())?);
        for _ in stored {
            self.expected.push(Expected {
                event: "Purge",
                w: None,
                outcome: None,
            });
        }
        self.lines().await?;
        Ok(())
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}
