#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! M-05 in model shape: the SuiteInbox trace test.
//!
//! The hub sends `family.membership_changed` events `e1` (revision 1) and `e2`
//! (revision 2) to `PostgresPlatformInbox::receive`, from two workers that can
//! be in flight at once. Each request's `prepare` waits at a gate, so the driver
//! can hold a request between the receipt pre-read and the receipt
//! transaction, drop it there (`Cancel`), or let it commit. The handler is
//! revision-guarded: it raises `product_state.rev` only to a newer revision.
//! Receipts are purged with `purge_received_before`. With `BAUKIT_TRACE_DIR`
//! set, every seed writes `SuiteInbox/inbox_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `SuiteInboxTrace.tla`.
use std::{
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::{SignedDuration, Timestamp};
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

fn revision(event: usize) -> u64 {
    if event == 0 { 1 } else { 2 }
}

fn good_hash(event: usize) -> [u8; 32] {
    [u8::try_from(event + 1).unwrap_or(u8::MAX); 32]
}

fn decode(seed: u64, event: usize) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": format!("seed-{seed}-{}", EVENTS[event]),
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

/// `prepare` signals its arrival and waits; `handle` applies newer revisions.
struct GatedHandler {
    arrived: Mutex<Option<oneshot::Sender<()>>>,
    gate: tokio::sync::Mutex<Option<oneshot::Receiver<()>>>,
    seed: i64,
    effect: Arc<AtomicBool>,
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
        self.effect.store(applied == 1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn suite_inbox_trace_applies_each_event_once() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    sqlx::raw_sql("CREATE TABLE product_state (seed bigint PRIMARY KEY, rev bigint NOT NULL)")
        .execute(&pool)
        .await?;
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("inbox_trace", seed)?);
        Machine::new(seed, &sink, &pool).await?.run().await?;
        sink.finish().await?;
    }
    Ok(())
}

struct InFlight {
    event: usize,
    tampered: bool,
    gate: oneshot::Sender<()>,
    effect: Arc<AtomicBool>,
    task: JoinHandle<Receipt>,
}

struct Machine<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    seed: u64,
    pool: PgPool,
    inbox: Arc<PostgresPlatformInbox>,
    events: Vec<PlatformEvent>,
    acked: [bool; 2],
    workers: Vec<Option<InFlight>>,
}

impl<'a> Machine<'a> {
    async fn new(seed: u64, sink: &'a SelectedTraceSink, pool: &PgPool) -> Result<Self, TestError> {
        sqlx::query("INSERT INTO product_state(seed, rev) VALUES($1, 0)")
            .bind(i64::try_from(seed)?)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM platform_inbound_receipts")
            .execute(pool)
            .await?;
        Ok(Self {
            sink,
            random: Random(seed),
            seed,
            pool: pool.clone(),
            inbox: Arc::new(PostgresPlatformInbox::new(pool.clone())),
            events: vec![decode(seed, 0)?, decode(seed, 1)?],
            acked: [false; 2],
            workers: WORKERS.iter().map(|_| None).collect(),
        })
    }

    async fn run(mut self) -> Result<(), TestError> {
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
        Ok(())
    }

    async fn state_rev(&self) -> Result<i64, TestError> {
        Ok(
            sqlx::query_scalar("SELECT rev FROM product_state WHERE seed=$1")
                .bind(i64::try_from(self.seed)?)
                .fetch_one(&self.pool)
                .await?,
        )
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
        let (w, e, body) = (
            WORKERS[worker],
            EVENTS[event],
            if tampered { "tampered" } else { "good" },
        );
        trace_event!(self.sink, model: MODEL, node: "hub", event: "Send",
            args: { w: w, e: e, body: body }, state: {});
        let (arrived_tx, arrived) = oneshot::channel();
        let (gate, gate_rx) = oneshot::channel();
        let effect = Arc::new(AtomicBool::new(false));
        let handler = GatedHandler {
            arrived: Mutex::new(Some(arrived_tx)),
            gate: tokio::sync::Mutex::new(Some(gate_rx)),
            seed: i64::try_from(self.seed)?,
            effect: Arc::clone(&effect),
        };
        let inbox = Arc::clone(&self.inbox);
        let platform_event = self.events[event].clone();
        let mut task =
            tokio::spawn(async move { inbox.receive(&platform_event, hash, &handler).await });
        tokio::select! {
            biased;
            Ok(()) = arrived => {
                trace_event!(self.sink, model: MODEL, node: w, event: "PreRead",
                    args: { w: w }, state: { outcome: "prepared" });
                self.workers[worker] = Some(InFlight { event, tampered, gate, effect, task });
            }
            receipt = &mut task => {
                let outcome = self.answer(event, tampered, receipt?);
                trace_event!(self.sink, model: MODEL, node: w, event: "PreRead",
                    args: { w: w }, state: { outcome: outcome });
            }
        }
        Ok(())
    }

    async fn commit(&mut self, worker: usize) -> Result<(), TestError> {
        let Some(flight) = self.workers[worker].take() else {
            return Ok(());
        };
        let _ = flight.gate.send(());
        let receipt = flight.task.await?;
        let outcome = self.answer(flight.event, flight.tampered, receipt);
        let (state_rev, effect) = (
            self.state_rev().await?,
            flight.effect.load(Ordering::SeqCst),
        );
        let w = WORKERS[worker];
        trace_event!(self.sink, model: MODEL, node: w, event: "Commit",
            args: { w: w }, state: { outcome: outcome, stateRev: state_rev, effect: effect });
        Ok(())
    }

    /// The request is dropped while `prepare` waits: nothing is written.
    async fn cancel(&mut self, worker: usize) -> Result<(), TestError> {
        let Some(flight) = self.workers[worker].take() else {
            return Ok(());
        };
        flight.task.abort();
        let _ = flight.task.await;
        let w = WORKERS[worker];
        trace_event!(self.sink, model: MODEL, node: w, event: "Cancel", args: { w: w }, state: {});
        Ok(())
    }

    async fn purge(&self) -> Result<(), TestError> {
        let stored: Vec<String> =
            sqlx::query_scalar("SELECT event_id FROM platform_inbound_receipts ORDER BY event_id")
                .fetch_all(&self.pool)
                .await?;
        let cutoff = Timestamp::now() + SignedDuration::from_hours(1);
        let purged = self
            .inbox
            .purge_received_before(cutoff, PURGE_BATCH)
            .await?;
        assert_eq!(purged, u64::try_from(stored.len())?);
        for id in stored {
            let e = EVENTS
                .iter()
                .copied()
                .find(|e| id.ends_with(e))
                .ok_or("a receipt of another event")?;
            trace_event!(self.sink, model: MODEL, node: "inbox", event: "Purge",
                args: { e: e }, state: {});
        }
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
