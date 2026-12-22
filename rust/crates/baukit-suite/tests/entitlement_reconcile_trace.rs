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

use baukit_erasure::{PostgresErasureStore, test_support::started_hash_keys};
use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::Timestamp;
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
/// One model tick: a free answer and a plan both live this long.
const TICK_SECONDS: i64 = FREE_CACHE_TTL_SECONDS;

/// The hub's revisions, one tier each, whether the account is open, and the clock everybody shares.
struct Hub {
    tiers: Vec<&'static str>,
    active: bool,
    now: i64,
}
impl Hub {
    fn answer(&self) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        let tier = self
            .tiers
            .last()
            .filter(|_| self.active)
            .ok_or(EntitlementSourceError::NoEntitlements)?;
        Ok(EntitlementSnapshot {
            subject: SUBJECT.into(),
            product_id: PRODUCT.into(),
            tier: (*tier).into(),
            features: Vec::new(),
            revision: u64::try_from(self.tiers.len())
                .map_err(|_| EntitlementSourceError::Invalid)?,
            valid_until: self.now + TICK_SECONDS,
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
        let answer = self.hub.lock().expect("hub").answer();
        *self.seen.lock().expect("seen") = answer.clone().ok();
        self.started.notify_one();
        self.gate.notified().await;
        if self.fails.load(Ordering::SeqCst) {
            return Err(EntitlementSourceError::Invalid);
        }
        answer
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

/// Hands the handler the hub's time, as the receiver does with the time of the request.
struct AtHubTime<H> {
    hub: Arc<Mutex<Hub>>,
    inner: Arc<H>,
}
impl<H: PlatformEventHandler> PlatformEventHandler for AtHubTime<H> {
    type Prepared = H::Prepared;
    async fn prepare(&self, event: &PlatformEvent) -> Result<Option<H::Prepared>, PlatformError> {
        let now = self.hub.lock().expect("hub").now;
        let now = Timestamp::from_second(now).map_err(|_| PlatformError::Invalid)?;
        self.inner.prepare_at(event, now).await
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.inner.handle(event, context).await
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
        "type": "hub.entitlements.changed",
        "userId": SUBJECT,
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": { "suiteSubject": SUBJECT, "product": PRODUCT, "revision": revision }
    });
    Ok(PlatformEventDecoder::new("hub".into(), None)?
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
            active: true,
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

    async fn set_active(&self, active: bool) {
        self.hub.lock().expect("hub").active = active;
        trace_event!(self.sink, model: MODEL, node: "hub", event: "SetActive",
            args: { active: active }, state: {});
    }

    /// Two free answers in one second give equal rows, which the model leaves out.
    fn may_pull(&self) -> bool {
        let held = self.readers.iter().any(|reader| reader.held.is_some())
            || self
                .receivers
                .iter()
                .any(|receiver| receiver.held.is_some());
        !held || self.hub.lock().expect("hub").active
    }

    async fn tick(&self) {
        let now = {
            let mut hub = self.hub.lock().expect("hub");
            hub.now += TICK_SECONDS;
            hub.now / TICK_SECONDS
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
        // The row can hold a newer revision that has expired since. Then the read fails, but it
        // did store its answer.
        if !matches!(
            answer,
            Err(EntitlementError::Platform(PlatformError::Unavailable))
        ) {
            answer?;
        }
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
        let inbox = Arc::clone(&self.inbox);
        let handler = AtHubTime {
            hub: Arc::clone(&self.hub),
            inner: Arc::clone(&receiver.handler),
        };
        let body_hash = [u8::try_from(event)?; 32];
        let mut task =
            tokio::spawn(async move { inbox.receive(&delivery, body_hash, &handler).await });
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
        match random.below(11) {
            0 => self.tick().await,
            1 => {
                self.hub_change(if random.below(2) == 0 { "free" } else { "paid" })
                    .await
            }
            2..=5 if self.readers[index].held.is_some() => {
                self.finish_read(index, fails).await?;
            }
            2..=5 if self.may_pull() => self.read(index).await?,
            2..=5 => {}
            10 => {
                let active = self.hub.lock().expect("hub").active;
                self.set_active(!active).await;
            }
            _ if self.receivers[index].held.is_some() => {
                self.finish_delivery(index, fails).await?;
            }
            _ if !self.may_pull() => {}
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

/// The account closes, its free answers expire, and it opens again with the revision it had.
#[tokio::test]
async fn a_plan_that_returns_replaces_the_free_row() -> Result<(), TestError> {
    let mut world = World::new(
        "entitlement_plan_returns",
        1,
        InMemoryEntitlementCache::default(),
        Arc::new(InMemoryPlatformInbox::default()),
    )?;
    world.read(0).await?;
    world.finish_read(0, false).await?;
    world.set_active(false).await;
    for _ in 0..3 {
        world.tick().await;
        world.read(0).await?;
        world.finish_read(0, false).await?;
    }
    world.set_active(true).await;
    world.tick().await;
    world.read(0).await?;
    world.finish_read(0, false).await?;
    let stored = world.stored().await?;
    world.sink.finish().await?;
    assert_eq!(stored, (1, "paid".into()));
    Ok(())
}

/// Two reads and an event hold the hub's answer while the product erases the subject.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_held_answer_does_not_undo_an_erasure() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
        baukit_erasure::POSTGRES_MIGRATION_SQL,
        baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
        baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
        baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
        PLATFORM_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let keys = started_hash_keys(&pool)
        .await
        .map_err(|error| error.to_string())?;
    let erasures = PostgresErasureStore::new(pool.clone(), keys);
    let cache = PostgresEntitlementCache::new(pool.clone()).with_erasure_fence(erasures.clone());
    let inbox = PostgresPlatformInbox::new(pool.clone()).with_trace(SuiteInboxTrace::disabled());
    let mut world = World::new("entitlement_erasure", 1, cache, Arc::new(inbox))?;
    world.read(0).await?;
    world.finish_read(0, false).await?;
    world.tick().await;
    world.read(0).await?;
    world.read(1).await?;
    world.deliver(0, 1).await?;

    let mut erasure = pool.begin().await?;
    erasures.fence_subject(&mut erasure, SUBJECT).await?;
    PostgresEntitlementCache::forget_in_transaction(SUBJECT, &mut erasure).await?;
    erasure.commit().await?;
    trace_event!(world.sink, model: MODEL, node: "product", event: "Erase", args: {}, state: {});

    let receipt = world.receivers[0]
        .held
        .take()
        .ok_or("the event did not pull")?;
    world.receivers[0].source.open(false);
    assert_eq!(receipt.1.await??, ReceiptOutcome::Applied);
    trace_event!(world.sink, model: MODEL, node: "d1", event: "Apply",
        args: { delivery: "d1", event: 1, outcome: "applied" }, state: { rev: 0, tier: NO_TIER });
    world.finish_read(0, false).await?;
    world.finish_read(1, false).await?;
    let stored = world.stored().await?;
    world.sink.finish().await?;
    assert_eq!(stored, (0, NO_TIER.into()));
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
