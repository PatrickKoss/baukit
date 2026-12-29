//! "No entitlements" answers of the hub against purchases and late answers.
//!
//! The hub counts its revision per account and only when the entitlements change, so an account
//! that asks for months without a purchase still gets revision 1 with its first purchase.

use std::{
    collections::VecDeque,
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_core::clock::Clock;
use baukit_suite::platform::*;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::oneshot;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;
type Answer = Result<String, EntitlementSourceError>;

const ISSUER: &str = "https://accounts.example.test";
const PRODUCT: &str = "eigenruhe";
const FEATURE: &str = "eigenruhe.studio";
const SUBJECT: &str = "suite-test|alice";
const TICKET_SECONDS: i64 = 7 * 24 * 60 * 60;
const FREE_EXPIRES: i64 = FREE_CACHE_TTL_SECONDS + 1;
const REPLICAS: usize = 2;
/// How far the second replica's clock is ahead of the first one's, in seconds.
const CLOCKS: [i64; 3] = [0, 7, -7];

/// One process's clock. All processes share `time` and differ by `ahead` seconds.
#[derive(Clone)]
struct TestClock {
    time: Arc<AtomicI64>,
    ahead: Arc<AtomicI64>,
}
impl TestClock {
    fn starting_at(second: i64) -> Self {
        Self {
            time: Arc::new(AtomicI64::new(second)),
            ahead: Arc::default(),
        }
    }
    fn of_another_process(&self) -> Self {
        Self {
            time: Arc::clone(&self.time),
            ahead: Arc::default(),
        }
    }
    fn advance(&self, seconds: i64) {
        self.time.fetch_add(seconds, Ordering::SeqCst);
    }
    fn second(&self) -> i64 {
        self.time.load(Ordering::SeqCst) + self.ahead.load(Ordering::SeqCst)
    }
}
impl Clock for TestClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::from_second(self.second()).expect("in range")
    }
    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

fn signing_key() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("seed")
}
struct Keys;
impl TicketJwksSource for Keys {
    async fn fetch(&self) -> Result<TicketJwks, TicketError> {
        Ok(TicketJwks {
            keys: vec![TicketJwk {
                kid: "test".into(),
                kty: "OKP".into(),
                crv: "Ed25519".into(),
                x: URL_SAFE_NO_PAD.encode(signing_key().public_key().as_ref()),
                alg: Some("EdDSA".into()),
                key_use: Some("sig".into()),
                key_ops: None,
            }],
        })
    }
}

/// Answers with the state at the time of the call, and holds the next answer on request.
struct Hub {
    clock: TestClock,
    state: Mutex<Option<(&'static str, u64)>>,
    holds: Mutex<VecDeque<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}
impl Hub {
    fn set(&self, state: Option<(&'static str, u64)>) {
        *self.state.lock().expect("state") = state;
    }
    fn hold_next(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (answered, seen) = oneshot::channel();
        let (release, released) = oneshot::channel();
        self.holds
            .lock()
            .expect("holds")
            .push_back((answered, released));
        (seen, release)
    }
    fn answer(&self) -> Answer {
        let (tier, revision) =
            (*self.state.lock().expect("state")).ok_or(EntitlementSourceError::NoEntitlements)?;
        let features: &[&str] = if tier == "free" { &[] } else { &[FEATURE] };
        let now = self.clock.second();
        Ok(sign(&json!({
            "iss": ISSUER, "sub": SUBJECT, "aud": PRODUCT, "tier": tier, "features": features,
            "rev": revision, "iat": now, "exp": now + TICKET_SECONDS
        })))
    }
}
impl TicketSource for Hub {
    async fn ticket(&self, _: &str) -> Answer {
        let answer = self.answer();
        let hold = self.holds.lock().expect("holds").pop_front();
        if let Some((answered, released)) = hold {
            answered.send(()).expect("the test waits");
            released.await.expect("the test releases");
        }
        answer
    }
}
fn sign(claims: &Value) -> String {
    let encode =
        |value: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).expect("serializable"));
    let input = format!(
        "{}.{}",
        encode(&json!({"alg": "EdDSA", "kid": "test"})),
        encode(claims)
    );
    let signature = URL_SAFE_NO_PAD.encode(signing_key().sign(input.as_bytes()).as_ref());
    format!("{input}.{signature}")
}

struct NoCredits;
impl Credits for NoCredits {
    async fn reserve(&self, _: &str, _: u64, _: &str) -> Result<CreditHold, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn settle(&self, _: Uuid, _: u64) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn release(&self, _: Uuid) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn balance(&self, _: &str) -> Result<CreditBalance, CreditsError> {
        Err(CreditsError::Unavailable)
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

type Source = VerifiedTicketSource<Hub, Keys, TestClock>;
type Plan<C> = HubAccountPlan<C, Source, NoCredits, NoOrganizationGrants, TestClock>;
type Entitled<C> = EntitlementEventHandler<C, Source, Ignore>;

/// Prepares events at the time of the test, as the receiver does with its own clock.
struct Handler<C> {
    clock: TestClock,
    inner: Entitled<C>,
}
impl<C: EntitlementCache> PlatformEventHandler for Handler<C> {
    type Prepared = <Entitled<C> as PlatformEventHandler>::Prepared;
    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.inner.prepare_at(event, self.clock.now()).await
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.inner.handle(event, context).await
    }
}

struct World<C, I> {
    clock: TestClock,
    second_clock: TestClock,
    hub: Arc<Hub>,
    cache: Arc<C>,
    inbox: I,
    plans: Vec<Arc<Plan<C>>>,
    handler: Handler<C>,
}
impl<C: EntitlementCache, I: PlatformInbox> World<C, I> {
    fn new(cache: C, inbox: I) -> TestResult<Self> {
        let clock = TestClock::starting_at(1_800_000_000);
        let second_clock = clock.of_another_process();
        let hub = Arc::new(Hub {
            clock: clock.clone(),
            state: Mutex::new(None),
            holds: Mutex::default(),
        });
        let cache = Arc::new(cache);
        let source = |clock: &TestClock| -> TestResult<Source> {
            let verifier = TicketVerifier::with_source_and_clock(
                ISSUER.into(),
                PRODUCT.into(),
                Arc::new(Keys),
                clock.clone(),
            )?;
            Ok(VerifiedTicketSource::new(Arc::clone(&hub), verifier))
        };
        let plan = |clock: &TestClock| -> TestResult<Arc<Plan<C>>> {
            Ok(Arc::new(
                HubAccountPlan::new(
                    PRODUCT.into(),
                    source(clock)?,
                    Arc::clone(&cache),
                    Arc::new(NoCredits),
                    "https://accounts.example.test/plans",
                )?
                .with_clock(Arc::new(clock.clone())),
            ))
        };
        Ok(Self {
            plans: vec![plan(&clock)?, plan(&second_clock)?],
            handler: Handler {
                clock: clock.clone(),
                inner: EntitlementEventHandler::new(
                    PRODUCT.into(),
                    Arc::clone(&cache),
                    Arc::new(source(&clock)?),
                    Arc::new(Ignore),
                ),
            },
            hub,
            clock,
            second_clock,
            cache,
            inbox,
        })
    }

    async fn deliver(&self, revision: u64) -> TestResult<Result<ReceiptOutcome, PlatformError>> {
        let event = PlatformEventDecoder::new("hub".into(), None)?.decode(
            &serde_json::to_vec(&json!({
                "eventId": format!("entitlements-{revision}"),
                "type": "hub.entitlements.changed",
                "userId": SUBJECT,
                "occurredAt": self.clock.now(),
                "sourceApp": "hub",
                "schemaVersion": 1,
                "payload": {
                    "suiteSubject": SUBJECT, "product": PRODUCT, "revision": revision
                }
            }))?,
            self.clock.now(),
        )?;
        Ok(self.inbox.receive(&event, [7; 32], &self.handler).await)
    }

    /// Forgets the subject and sets the second replica's clock `ahead` seconds off.
    async fn start_without_a_row(&self, ahead: i64) -> TestResult {
        self.cache.forget(SUBJECT).await?;
        self.hub.set(None);
        self.second_clock.ahead.store(ahead, Ordering::SeqCst);
        Ok(())
    }

    async fn stored(&self) -> TestResult<Option<(String, u64)>> {
        Ok(self
            .cache
            .retained(SUBJECT, PRODUCT)
            .await?
            .map(|row| (row.tier, row.revision)))
    }

    async fn tiers(&self) -> Vec<Result<String, PlanError>> {
        let mut tiers = Vec::new();
        for plan in &self.plans {
            tiers.push(plan.current(SUBJECT).await.map(|current| current.tier));
        }
        tiers
    }

    /// The row that revisions counted up by free answers have left behind.
    async fn free_row_at(&self, revision: u64) -> TestResult {
        Ok(self
            .cache
            .store(&EntitlementSnapshot {
                subject: SUBJECT.into(),
                product_id: PRODUCT.into(),
                tier: "free".into(),
                features: Vec::new(),
                revision,
                valid_until: self.clock.second() + FREE_CACHE_TTL_SECONDS,
                grace_until: None,
            })
            .await?)
    }

    fn all(tier: &str) -> Vec<Result<String, PlanError>> {
        vec![Ok(tier.to_owned()); REPLICAS]
    }

    async fn free_answers_do_not_block_the_first_purchase(&self) -> TestResult {
        for round in 0..6 {
            self.plans[round % REPLICAS].refresh(SUBJECT).await?;
            self.clock.advance(FREE_EXPIRES);
        }
        self.hub.set(Some(("premium", 1)));
        assert_eq!(self.plans[0].refresh(SUBJECT).await?.tier, "premium");
        assert_eq!(self.tiers().await, Self::all("premium"));
        assert_eq!(self.stored().await?, Some(("premium".into(), 1)));
        Ok(())
    }

    async fn a_stuck_row_recovers_with_the_next_read(&self) -> TestResult {
        self.free_row_at(5).await?;
        self.clock.advance(FREE_EXPIRES);
        self.hub.set(Some(("premium", 1)));
        assert_eq!(self.tiers().await, Self::all("premium"));
        assert_eq!(self.stored().await?, Some(("premium".into(), 1)));
        Ok(())
    }

    async fn a_stuck_row_recovers_with_the_event(&self) -> TestResult {
        self.free_row_at(5).await?;
        self.hub.set(Some(("premium", 1)));
        assert_eq!(self.deliver(1).await?, Ok(ReceiptOutcome::Applied));
        assert_eq!(self.stored().await?, Some(("premium".into(), 1)));
        assert_eq!(self.tiers().await, Self::all("premium"));
        Ok(())
    }

    async fn an_account_that_is_active_again_gets_its_plan_back(&self) -> TestResult {
        self.hub.set(Some(("premium", 4)));
        self.plans[0].refresh(SUBJECT).await?;
        self.hub.set(None);
        self.plans[0].refresh(SUBJECT).await?;
        assert_eq!(self.tiers().await, Self::all("free"));
        self.hub.set(Some(("premium", 4)));
        self.clock.advance(FREE_EXPIRES);
        assert_eq!(self.tiers().await, Self::all("premium"));
        Ok(())
    }

    async fn a_held_paid_answer_does_not_undo_a_free_one(&self) -> TestResult {
        self.hub.set(Some(("premium", 4)));
        self.plans[0].refresh(SUBJECT).await?;
        self.clock.advance(1);
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let held = tokio::spawn(async move { plan.refresh(SUBJECT).await });
        answered.await?;
        self.hub.set(None);
        self.plans[1].refresh(SUBJECT).await?;
        release.send(()).map_err(|()| "the held call ended")?;
        held.await??;
        assert_eq!(self.tiers().await, Self::all("free"));
        self.clock.advance(FREE_EXPIRES);
        assert_eq!(self.tiers().await, Self::all("free"));
        Ok(())
    }

    async fn a_held_paid_answer_does_not_undo_a_free_read_of_an_expired_row(&self) -> TestResult {
        self.hub.set(Some(("premium", 4)));
        self.plans[0].refresh(SUBJECT).await?;
        self.clock.advance(TICKET_SECONDS - 1);
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let held = tokio::spawn(async move { plan.refresh(SUBJECT).await });
        answered.await?;
        self.clock.advance(1);
        self.hub.set(None);
        assert_eq!(self.plans[1].current(SUBJECT).await?.tier, "free");
        release.send(()).map_err(|()| "the held call ended")?;
        held.await??;
        assert_eq!(self.tiers().await, Self::all("free"));
        Ok(())
    }

    async fn a_held_free_answer_does_not_undo_a_purchase(&self) -> TestResult {
        self.free_row_at(5).await?;
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let held = tokio::spawn(async move { plan.refresh(SUBJECT).await });
        answered.await?;
        self.hub.set(Some(("premium", 1)));
        assert_eq!(self.deliver(1).await?, Ok(ReceiptOutcome::Applied));
        release.send(()).map_err(|()| "the held call ended")?;
        held.await??;
        assert_eq!(self.tiers().await, Self::all("premium"));
        Ok(())
    }

    async fn an_older_paid_answer_does_not_undo_a_cancellation(&self) -> TestResult {
        self.hub.set(Some(("premium", 4)));
        self.plans[0].refresh(SUBJECT).await?;
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let held = tokio::spawn(async move { plan.refresh(SUBJECT).await });
        answered.await?;
        self.hub.set(Some(("free", 5)));
        assert_eq!(self.deliver(5).await?, Ok(ReceiptOutcome::Applied));
        release.send(()).map_err(|()| "the held call ended")?;
        held.await??;
        assert_eq!(self.tiers().await, Self::all("free"));
        Ok(())
    }

    /// A refresh that has the hub's answer and has not stored it yet.
    async fn held(&self, replica: usize) -> TestResult<Held> {
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[replica]);
        let call = tokio::spawn(async move { plan.refresh(SUBJECT).await });
        answered.await?;
        Ok(Held { release, call })
    }

    /// Both replicas answer `tier`, now and after every free row expired.
    async fn stays(&self, tier: &str) -> TestResult {
        assert_eq!(self.tiers().await, Self::all(tier));
        self.clock.advance(FREE_EXPIRES);
        assert_eq!(self.tiers().await, Self::all(tier));
        Ok(())
    }

    async fn without_a_row_a_held_paid_answer_does_not_undo_a_free_one(&self) -> TestResult {
        for ahead in CLOCKS {
            self.start_without_a_row(ahead).await?;
            self.hub.set(Some(("premium", 4)));
            let held = self.held(0).await?;
            self.hub.set(None);
            self.plans[1].refresh(SUBJECT).await?;
            held.finish().await?;
            self.stays("free").await?;
        }
        Ok(())
    }

    async fn without_a_row_a_held_free_answer_does_not_undo_a_purchase(&self) -> TestResult {
        for ahead in CLOCKS {
            self.start_without_a_row(ahead).await?;
            let held = self.held(0).await?;
            self.hub.set(Some(("premium", 1)));
            self.plans[1].refresh(SUBJECT).await?;
            held.finish().await?;
            self.stays("premium").await?;
        }
        Ok(())
    }

    /// The free answer is the newer one here, but it finds what the test above finds.
    async fn without_a_row_a_paid_answer_does_not_hide_an_ended_plan(&self) -> TestResult {
        for ahead in CLOCKS {
            self.start_without_a_row(ahead).await?;
            self.hub.set(Some(("premium", 1)));
            let paid = self.held(0).await?;
            self.hub.set(None);
            let free = self.held(1).await?;
            paid.finish().await?;
            free.finish().await?;
            self.stays("free").await?;
        }
        Ok(())
    }

    async fn without_a_row_a_free_answer_does_not_hide_a_purchase(&self) -> TestResult {
        for ahead in CLOCKS {
            self.start_without_a_row(ahead).await?;
            let free = self.held(0).await?;
            self.hub.set(Some(("premium", 1)));
            let paid = self.held(1).await?;
            free.finish().await?;
            paid.finish().await?;
            self.stays("premium").await?;
        }
        Ok(())
    }

    async fn a_held_paid_answer_does_not_undo_a_free_one_of_the_same_second(&self) -> TestResult {
        for ahead in CLOCKS {
            self.start_without_a_row(ahead).await?;
            self.plans[1].refresh(SUBJECT).await?;
            self.hub.set(Some(("premium", 1)));
            let held = self.held(0).await?;
            self.hub.set(None);
            self.plans[1].refresh(SUBJECT).await?;
            held.finish().await?;
            self.stays("free").await?;
        }
        Ok(())
    }

    async fn events_around_a_held_paid_answer_leave_the_ended_plan_free(&self) -> TestResult {
        self.hub.set(Some(("premium", 1)));
        let held = self.held(0).await?;
        self.hub.set(None);
        assert_eq!(self.deliver(1).await?, Ok(ReceiptOutcome::Applied));
        held.finish().await?;
        self.stays("free").await?;
        assert_eq!(self.deliver(2).await?, Ok(ReceiptOutcome::Applied));
        self.stays("free").await
    }

    async fn an_event_that_paid_answers_overtake_does_not_undo_a_free_one(&self) -> TestResult {
        self.hub.set(Some(("premium", 1)));
        let (answered, release) = self.hub.hold_next();
        let event = self.deliver(1);
        let others = async {
            answered.await?;
            self.hub.set(None);
            self.plans[1].refresh(SUBJECT).await?;
            release.send(()).map_err(|()| "the event ended")?;
            TestResult::Ok(())
        };
        let (receipt, others) = tokio::join!(event, others);
        others?;
        assert_eq!(receipt?, Ok(ReceiptOutcome::Applied));
        self.stays("free").await?;
        self.hub.set(Some(("premium", 2)));
        assert_eq!(self.deliver(2).await?, Ok(ReceiptOutcome::Applied));
        self.stays("premium").await
    }

    async fn a_read_that_meets_another_answer_asks_again(&self) -> TestResult {
        self.hub.set(Some(("premium", 1)));
        let (answered, release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let read = tokio::spawn(async move { plan.current(SUBJECT).await });
        answered.await?;
        self.hub.set(None);
        self.plans[1].refresh(SUBJECT).await?;
        release.send(()).map_err(|()| "the held call ended")?;
        assert_eq!(read.await??.tier, "free");
        self.stays("free").await
    }

    async fn a_read_that_keeps_meeting_other_answers_returns_its_own(&self) -> TestResult {
        self.start_without_a_row(0).await?;
        let (mut answered, mut release) = self.hub.hold_next();
        let plan = Arc::clone(&self.plans[0]);
        let mut read = tokio::spawn(async move { plan.current(SUBJECT).await });
        for last in [false, false, true] {
            tokio::select! {
                asked = answered => asked?,
                read = &mut read => return Err(format!("the read ended early: {read:?}").into()),
            }
            self.plans[1].refresh(SUBJECT).await?;
            let next = (!last).then(|| self.hub.hold_next());
            release.send(()).map_err(|()| "the held call ended")?;
            let Some(next) = next else { break };
            (answered, release) = next;
        }
        assert_eq!(read.await??.tier, "free");
        self.stays("free").await
    }
}

struct Held {
    release: oneshot::Sender<()>,
    call: tokio::task::JoinHandle<Result<AccountEntitlement, PlanError>>,
}
impl Held {
    async fn finish(self) -> TestResult {
        self.release.send(()).map_err(|()| "the held call ended")?;
        self.call.await??;
        Ok(())
    }
}

macro_rules! in_both_caches {
    ($($name:ident),+ $(,)?) => {
        mod in_memory {
            use super::*;
            $(#[tokio::test]
            async fn $name() -> TestResult {
                World::new(InMemoryEntitlementCache::default(), InMemoryPlatformInbox::default())?
                    .$name()
                    .await
            })+
        }
        mod in_postgres {
            use super::*;
            $(#[tokio::test]
            #[ignore = "requires Docker PostgreSQL"]
            async fn $name() -> TestResult {
                let database = baukit_test::start_postgres().await?;
                let pool = PgPool::connect(database.connection_url()).await?;
                sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
                World::new(
                    PostgresEntitlementCache::without_accounts(pool.clone()),
                    PostgresPlatformInbox::new(pool),
                )?
                .$name()
                .await
            })+
        }
    };
}
in_both_caches!(
    free_answers_do_not_block_the_first_purchase,
    a_stuck_row_recovers_with_the_next_read,
    a_stuck_row_recovers_with_the_event,
    an_account_that_is_active_again_gets_its_plan_back,
    a_held_paid_answer_does_not_undo_a_free_one,
    a_held_paid_answer_does_not_undo_a_free_read_of_an_expired_row,
    a_held_free_answer_does_not_undo_a_purchase,
    an_older_paid_answer_does_not_undo_a_cancellation,
    without_a_row_a_held_paid_answer_does_not_undo_a_free_one,
    without_a_row_a_held_free_answer_does_not_undo_a_purchase,
    without_a_row_a_paid_answer_does_not_hide_an_ended_plan,
    without_a_row_a_free_answer_does_not_hide_a_purchase,
    a_held_paid_answer_does_not_undo_a_free_one_of_the_same_second,
    events_around_a_held_paid_answer_leave_the_ended_plan_free,
    an_event_that_paid_answers_overtake_does_not_undo_a_free_one,
    a_read_that_meets_another_answer_asks_again,
    a_read_that_keeps_meeting_other_answers_returns_its_own,
);
