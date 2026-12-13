#![cfg(test)]
#![cfg(all(
    feature = "platform",
    feature = "postgres",
    feature = "trace-validation"
))]
//! The EntitlementReconcile trace test.
//!
//! Two processes read one subject's entitlement through [`Entitlements`] and share one cache. Two
//! receivers pass the hub's change events to an inbox with an [`EntitlementEventHandler`]. Every
//! hub pull takes its answer when it starts and waits at a gate, so the hub, the clock and the
//! other requests move while it is held. With `BAUKIT_TRACE_DIR` set, every seed writes
//! `EntitlementReconcile/<test>-<seed>.ndjson`, which `models/trace-check.sh` checks against
//! `EntitlementReconcileTrace.tla`.

use std::{
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use sqlx::PgPool;
use tokio::{sync::Notify, task::JoinHandle};

type TestError = Box<dyn Error + Send + Sync>;
type Read = Result<EntitlementRead, EntitlementError>;
type Receipt = Result<ReceiptOutcome, PlatformError>;

const MODEL: &str = "EntitlementReconcile";
const SUBJECT: &str = "suite-test|alice";
const PRODUCT: &str = "bv";
const REQUESTS: [&str; 2] = ["q1", "q2"];
const DELIVERIES: [&str; 2] = ["d1", "d2"];
const SEEDS: u64 = 12;
const STEPS: usize = 60;
const NO_TIER: &str = "none";

/// The hub's revisions, one tier each, and the clock everybody shares.
struct Hub {
    tiers: Vec<&'static str>,
    now: i64,
}
impl Hub {
    fn answer(&self) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        let tier = self
            .tiers
            .last()
            .ok_or(EntitlementSourceError::NoEntitlements)?;
        Ok(EntitlementSnapshot {
            subject: SUBJECT.into(),
            product_id: PRODUCT.into(),
            tier: (*tier).into(),
            features: Vec::new(),
            revision: u64::try_from(self.tiers.len())
                .map_err(|_| EntitlementSourceError::Invalid)?,
            valid_until: self.now + 1,
            grace_until: None,
        })
    }
}

/// One caller's connection to the hub. A pull signals `started` with the answer it got and
/// returns once `gate` opens, with a failure when `fails` is set.
struct GatedSource {
    hub: Arc<Mutex<Hub>>,
    seen: Mutex<Option<EntitlementSnapshot>>,
    started: Notify,
    gate: Notify,
    fails: AtomicBool,
}
impl GatedSource {
    fn new(hub: &Arc<Mutex<Hub>>) -> Arc<Self> {
        Arc::new(Self {
            hub: Arc::clone(hub),
            seen: Mutex::new(None),
            started: Notify::new(),
            gate: Notify::new(),
            fails: AtomicBool::new(false),
        })
    }
    fn open(&self, fails: bool) {
        self.fails.store(fails, Ordering::SeqCst);
        self.gate.notify_one();
    }
    fn pulled(&self) -> Result<(u32, String), TestError> {
        row(self.seen.lock().expect("seen").clone())
    }
}
impl EntitlementSource for GatedSource {
    async fn pull(&self, _: &str, _: &str) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        let answer = self.hub.lock().expect("hub").answer()?;
        *self.seen.lock().expect("seen") = Some(answer.clone());
        self.started.notify_one();
        self.gate.notified().await;
        if self.fails.load(Ordering::SeqCst) {
            return Err(EntitlementSourceError::Invalid);
        }
        Ok(answer)
    }
}

struct Ignore;
impl PlatformEventHandler for Ignore {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn row(snapshot: Option<EntitlementSnapshot>) -> Result<(u32, String), TestError> {
    snapshot.map_or_else(
        || Ok((0, NO_TIER.into())),
        |snapshot| Ok((snapshot.revision.try_into()?, snapshot.tier)),
    )
}

fn entitlements_changed(run: &str, revision: u32) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": format!("{run}-revision-{revision}"),
        "type": "schluesselbund.entitlements.changed",
        "userId": SUBJECT,
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": "schluesselbund",
        "schemaVersion": 1,
        "payload": { "suiteSubject": SUBJECT, "product": PRODUCT, "revision": revision }
    });
    Ok(PlatformEventDecoder::new("schluesselbund".into(), None)?
        .decode(&serde_json::to_vec(&body)?, "2027-01-15T08:00:00Z".parse()?)?)
}

struct Reader<C> {
    entitlements: Entitlements<C, GatedSource>,
    source: Arc<GatedSource>,
    held: Option<JoinHandle<Read>>,
}

struct Receiver<C> {
    handler: Arc<EntitlementEventHandler<C, GatedSource, Ignore>>,
    source: Arc<GatedSource>,
    held: Option<(u32, JoinHandle<Receipt>)>,
}

struct World<C, I> {
    run: String,
    hub: Arc<Mutex<Hub>>,
    cache: Arc<C>,
    inbox: Arc<I>,
    readers: [Reader<C>; 2],
    receivers: [Receiver<C>; 2],
    newest_applied: u32,
    sink: SelectedTraceSink,
}

impl<C: EntitlementCache, I: PlatformInbox> World<C, I> {
    fn new(test: &str, seed: u64, cache: C, inbox: Arc<I>) -> Result<Self, TestError> {
        let hub = Arc::new(Mutex::new(Hub {
            tiers: vec!["paid"],
            now: 0,
        }));
        let cache = Arc::new(cache);
        let reader = || {
            let source = GatedSource::new(&hub);
            Reader {
                entitlements: Entitlements::hub(
                    PRODUCT.into(),
                    Arc::clone(&cache),
                    Arc::clone(&source),
                ),
                source,
                held: None,
            }
        };
        let receiver = || {
            let source = GatedSource::new(&hub);
            Receiver {
                handler: Arc::new(EntitlementEventHandler::new(
                    PRODUCT.into(),
                    Arc::clone(&cache),
                    Arc::clone(&source),
                    Arc::new(Ignore),
                )),
                source,
                held: None,
            }
        };
        Ok(Self {
            run: format!("{test}-{seed}"),
            readers: [reader(), reader()],
            receivers: [receiver(), receiver()],
            hub,
            cache,
            inbox,
            newest_applied: 0,
            sink: SelectedTraceSink::from_env(TraceRun::new(test, seed)?),
        })
    }

    fn now(&self) -> i64 {
        self.hub.lock().expect("hub").now
    }

    fn revisions(&self) -> u32 {
        u32::try_from(self.hub.lock().expect("hub").tiers.len()).expect("few revisions")
    }

    async fn stored(&self) -> Result<(u32, String), TestError> {
        row(self.cache.retained(SUBJECT, PRODUCT).await?)
    }

    /// The stored row, which may not be older than an event the product applied.
    async fn checked_row(&self) -> Result<(u32, String), TestError> {
        let (revision, tier) = self.stored().await?;
        assert!(
            revision >= self.newest_applied,
            "{}: the row is at revision {revision} after the event for {}",
            self.run,
            self.newest_applied
        );
        Ok((revision, tier))
    }

    async fn hub_change(&self, tier: &'static str) {
        self.hub.lock().expect("hub").tiers.push(tier);
        let rev = self.revisions();
        trace_event!(self.sink, model: MODEL, node: "hub", event: "HubChange",
            args: { tier: tier }, state: { rev: rev });
    }

    async fn tick(&self) {
        let now = {
            let mut hub = self.hub.lock().expect("hub");
            hub.now += 1;
            hub.now
        };
        trace_event!(self.sink, model: MODEL, node: "clock", event: "Tick",
            args: {}, state: { now: now });
    }

    async fn read(&mut self, index: usize) -> Result<(), TestError> {
        let now = self.now();
        let name = REQUESTS[index];
        let reader = &mut self.readers[index];
        let entitlements = reader.entitlements.clone();
        let mut task = tokio::spawn(async move { entitlements.read(SUBJECT, now).await });
        tokio::select! {
            answer = &mut task => {
                let (rev, tier) = row(Some(answer??.snapshot))?;
                trace_event!(self.sink, model: MODEL, node: name, event: "CachedRead",
                    args: { request: name },
                    state: { rev: rev, tier: tier.as_str() });
            }
            () = reader.source.started.notified() => {
                let (rev, tier) = reader.source.pulled()?;
                reader.held = Some(task);
                trace_event!(self.sink, model: MODEL, node: name, event: "Pull",
                    args: { request: name }, state: { rev: rev, tier: tier.as_str() });
            }
        }
        Ok(())
    }

    async fn finish_read(&mut self, index: usize, fails: bool) -> Result<(), TestError> {
        let name = REQUESTS[index];
        let reader = &mut self.readers[index];
        let Some(task) = reader.held.take() else {
            return Ok(());
        };
        reader.source.open(fails);
        let answer = task.await?;
        if fails {
            assert!(matches!(answer, Err(EntitlementError::Unavailable { .. })));
            trace_event!(self.sink, model: MODEL, node: name, event: "Abandon",
                args: { request: name }, state: {});
            return Ok(());
        }
        answer?;
        let (rev, tier) = self.stored().await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "Store",
            args: { request: name }, state: { rev: rev, tier: tier.as_str() });
        self.checked_row().await?;
        Ok(())
    }

    async fn deliver(&mut self, index: usize, event: u32) -> Result<(), TestError> {
        let name = DELIVERIES[index];
        let delivery = entitlements_changed(&self.run, event)?;
        let receiver = &mut self.receivers[index];
        let (inbox, handler) = (Arc::clone(&self.inbox), Arc::clone(&receiver.handler));
        let body_hash = [u8::try_from(event)?; 32];
        let mut task =
            tokio::spawn(async move { inbox.receive(&delivery, body_hash, &*handler).await });
        let outcome = tokio::select! {
            receipt = &mut task => receipt??,
            () = receiver.source.started.notified() => {
                let (rev, tier) = receiver.source.pulled()?;
                receiver.held = Some((event, task));
                trace_event!(self.sink, model: MODEL, node: name, event: "Prepare",
                    args: { delivery: name, event: event },
                    state: { rev: rev, tier: tier.as_str() });
                return Ok(());
            }
        };
        if outcome == ReceiptOutcome::Applied {
            return self.applied(index, event, outcome).await;
        }
        let (rev, tier) = self.checked_row().await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "Duplicate",
            args: { event: event }, state: { rev: rev, tier: tier.as_str() });
        Ok(())
    }

    async fn finish_delivery(&mut self, index: usize, fails: bool) -> Result<(), TestError> {
        let name = DELIVERIES[index];
        let receiver = &mut self.receivers[index];
        let Some((event, task)) = receiver.held.take() else {
            return Ok(());
        };
        receiver.source.open(fails);
        let receipt = task.await?;
        if fails {
            assert_eq!(receipt, Err(PlatformError::Unavailable));
            trace_event!(self.sink, model: MODEL, node: name, event: "AbandonEvent",
                args: { delivery: name }, state: {});
            return Ok(());
        }
        self.applied(index, event, receipt?).await
    }

    async fn applied(
        &mut self,
        index: usize,
        event: u32,
        outcome: ReceiptOutcome,
    ) -> Result<(), TestError> {
        let name = DELIVERIES[index];
        let outcome = match outcome {
            ReceiptOutcome::Applied => "applied",
            ReceiptOutcome::Duplicate => "duplicate",
        };
        let (rev, tier) = self.stored().await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "Apply",
            args: { delivery: name, event: event, outcome: outcome },
            state: { rev: rev, tier: tier.as_str() });
        self.newest_applied = self.newest_applied.max(event);
        self.checked_row().await?;
        Ok(())
    }

    async fn step(&mut self, random: &mut Random) -> Result<(), TestError> {
        let fails = random.below(6) == 0;
        let index = random.below(2);
        match random.below(10) {
            0 => self.tick().await,
            1 => {
                self.hub_change(if random.below(2) == 0 { "free" } else { "paid" })
                    .await
            }
            2..=5 if self.readers[index].held.is_some() => {
                self.finish_read(index, fails).await?;
            }
            2..=5 => self.read(index).await?,
            _ if self.receivers[index].held.is_some() => {
                self.finish_delivery(index, fails).await?;
            }
            _ => {
                let event = u32::try_from(random.below(usize::try_from(self.revisions())?))? + 1;
                self.deliver(index, event).await?;
            }
        }
        Ok(())
    }

    async fn run(mut self, seed: u64) -> Result<(), TestError> {
        let mut random = Random(seed);
        for _ in 0..STEPS {
            self.step(&mut random).await?;
        }
        for index in 0..REQUESTS.len() {
            self.finish_read(index, false).await?;
            self.finish_delivery(index, false).await?;
        }
        assert!(self.newest_applied > 0, "{} applied no event", self.run);
        self.sink.finish().await?;
        Ok(())
    }
}

#[tokio::test]
async fn memory_cache_trace_matches_the_model() -> Result<(), TestError> {
    for seed in 1..=SEEDS {
        World::new(
            "entitlement_memory",
            seed,
            InMemoryEntitlementCache::default(),
            Arc::new(InMemoryPlatformInbox::default()),
        )?
        .run(seed)
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_cache_trace_matches_the_model() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    for seed in 1..=SEEDS {
        let cache = PostgresEntitlementCache::new(pool.clone());
        cache.forget(SUBJECT).await?;
        let inbox =
            PostgresPlatformInbox::new(pool.clone()).with_trace(SuiteInboxTrace::disabled());
        World::new("entitlement_postgres", seed, cache, Arc::new(inbox))?
            .run(seed)
            .await?;
    }
    Ok(())
}

/// A read holds the paid revision while the event that took the tier away is applied.
#[tokio::test]
async fn a_held_read_does_not_undo_an_applied_event() -> Result<(), TestError> {
    let mut world = World::new(
        "entitlement_held_read",
        1,
        InMemoryEntitlementCache::default(),
        Arc::new(InMemoryPlatformInbox::default()),
    )?;
    world.read(0).await?;
    world.hub_change("free").await;
    world.deliver(0, 2).await?;
    world.finish_delivery(0, false).await?;
    world.finish_read(0, false).await?;
    assert_eq!(world.stored().await?, (2, "free".into()));
    world.sink.finish().await?;
    Ok(())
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
