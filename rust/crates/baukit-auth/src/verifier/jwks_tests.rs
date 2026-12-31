use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use baukit_resilience::ManualClock;
use proptest::prelude::*;
use tokio::{sync::Semaphore, task::JoinHandle};
use tracing_subscriber::layer::SubscriberExt as _;

use super::*;
use crate::key_flight::MAX_WAITING_LOOKUPS;

const TTL: Duration = Duration::from_secs(300);
const COOLDOWN: Duration = Duration::from_secs(30);
const GRACE: Duration = Duration::from_secs(600);
const WAIT_LIMIT: Duration = Duration::from_secs(10);
const KNOWN: &str = "known";
const ROTATED: &str = "rotated";

struct FakeSource {
    set: Mutex<JwkSet>,
    fetches: AtomicU64,
    down: AtomicBool,
    failure: Mutex<fn() -> VerificationError>,
    panics: AtomicBool,
    gate: Semaphore,
}

impl FakeSource {
    fn open() -> Arc<Self> {
        Self::with_permits(Semaphore::MAX_PERMITS)
    }

    /// Every fetch waits for a permit.
    fn gated() -> Arc<Self> {
        Self::with_permits(0)
    }

    fn with_permits(permits: usize) -> Arc<Self> {
        Arc::new(Self {
            set: Mutex::new(key_set(&[KNOWN])),
            fetches: AtomicU64::new(0),
            down: AtomicBool::new(false),
            failure: Mutex::new(|| VerificationError::JwksTimeout),
            panics: AtomicBool::new(false),
            gate: Semaphore::new(permits),
        })
    }

    fn fetches(&self) -> u64 {
        self.fetches.load(Ordering::SeqCst)
    }

    fn rotate(&self) {
        *self.set.lock().expect("set") = key_set(&[KNOWN, ROTATED]);
    }
}

impl FetchKeys for Arc<FakeSource> {
    async fn fetch(&self) -> Result<JwkSet, VerificationError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        self.gate
            .acquire()
            .await
            .map_err(|_| VerificationError::Unavailable)?
            .forget();
        assert!(!self.panics.load(Ordering::SeqCst), "scripted fetch panic");
        if self.down.load(Ordering::SeqCst) {
            return Err((self.failure.lock().expect("failure"))());
        }
        Ok(self.set.lock().expect("set").clone())
    }
}

fn key_set(kids: &[&str]) -> JwkSet {
    let keys = kids
        .iter()
        .map(|kid| serde_json::json!({"kty": "RSA", "kid": kid, "n": "AQAB", "e": "AQAB"}))
        .collect::<Vec<_>>();
    serde_json::from_value(serde_json::json!({ "keys": keys })).expect("key set")
}

/// A cache on a clock that only moves when a test sets it.
#[derive(Clone)]
struct Fixture {
    source: Arc<FakeSource>,
    cache: Arc<JwksCache<Arc<FakeSource>, Arc<ManualClock>>>,
    clock: Arc<ManualClock>,
    origin: Instant,
}

impl Fixture {
    fn new(source: Arc<FakeSource>) -> Self {
        let policy = JwksPolicy {
            ttl: TTL,
            cooldown: COOLDOWN,
            stale_grace: GRACE,
            wait_limit: WAIT_LIMIT,
        };
        Self::with_policy(source, policy)
    }

    fn with_policy(source: Arc<FakeSource>, policy: JwksPolicy) -> Self {
        let clock = Arc::new(ManualClock::new());
        Self {
            cache: Arc::new(JwksCache::with_clock(
                Arc::clone(&source),
                policy,
                Arc::clone(&clock),
            )),
            source,
            origin: clock.instant(),
            clock,
        }
    }

    fn set_time(&self, now: Duration) {
        self.clock
            .advance(now.saturating_sub(self.clock.instant() - self.origin));
    }

    async fn key_for(&self, kid: &str, now: Duration) -> Result<Jwk, VerificationError> {
        self.set_time(now);
        self.cache.key_for(kid).await
    }

    fn free_waiting_permits(&self) -> usize {
        self.cache.flights.free_waiting_permits()
    }

    /// Starts a lookup and lets it run until it finishes or waits on a fetch.
    async fn start(
        &self,
        kid: &'static str,
        now: Duration,
    ) -> JoinHandle<Result<Jwk, VerificationError>> {
        let fixture = self.clone();
        let call = tokio::spawn(async move { fixture.key_for(kid, now).await });
        settle().await;
        call
    }
}

/// Paused tokio time moves only when no task can run.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[tokio::test]
async fn thousand_unknown_kids_within_the_cooldown_fetch_at_most_once() {
    let fixture = Fixture::new(FakeSource::open());
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    for index in 0..1000_u64 {
        let result = fixture
            .key_for(&format!("random-{index}"), at(40 + index % 20))
            .await;
        assert!(matches!(result, Err(VerificationError::UnknownKeyId)));
    }
    assert_eq!(fixture.source.fetches(), 2);
}

#[tokio::test(start_paused = true)]
async fn known_kid_verifies_while_an_unknown_kid_fetch_is_in_flight() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.gate.add_permits(1);
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    let pending = fixture.start("missing", at(60)).await;
    assert_eq!(fixture.source.fetches(), 2);
    let known = tokio::time::timeout(at(1), fixture.key_for(KNOWN, at(61))).await;
    assert!(matches!(known, Ok(Ok(_))), "known kid waited on the fetch");
    fixture.source.gate.add_permits(1);
    assert!(matches!(
        pending.await.expect("task"),
        Err(VerificationError::UnknownKeyId)
    ));
}

#[tokio::test(start_paused = true)]
async fn a_stale_known_kid_returns_at_once_while_a_refresh_runs() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.gate.add_permits(1);
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    let refresh = fixture.start(KNOWN, at(301)).await;
    assert_eq!(fixture.source.fetches(), 2);
    let stale = tokio::time::timeout(at(1), fixture.key_for(KNOWN, at(302))).await;
    assert!(matches!(stale, Ok(Ok(_))), "stale kid waited on the fetch");
    fixture.source.gate.add_permits(1);
    refresh.await.expect("task").expect("refreshed");
    assert_eq!(fixture.source.fetches(), 2);
}

struct Warnings(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if *event.metadata().level() == tracing::Level::WARN {
            let mut fields = String::new();
            event.record(&mut tracing_subscriber::fmt::format::DefaultVisitor::new(
                tracing_subscriber::fmt::format::Writer::new(&mut fields),
                true,
            ));
            self.0.lock().expect("warnings").push(fields);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_fetch_logs_its_cause_once_with_and_without_a_caller() {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(Warnings(Arc::clone(&warnings)));
    let _guard = tracing::subscriber::set_default(subscriber);
    let _dispatch_that_makes_other_threads_register_callsites_with_all =
        tracing::Dispatch::new(tracing_subscriber::registry());
    let cause = VerificationError::JwksTimeout.to_string();
    let logged = || std::mem::take(&mut *warnings.lock().expect("warnings"));

    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.down.store(true, Ordering::SeqCst);
    fixture.start(KNOWN, at(0)).await.abort();
    fixture.source.gate.add_permits(1);
    settle().await;
    let abandoned = logged();
    assert!(
        matches!(abandoned.as_slice(), [line] if line.contains(&cause)),
        "{abandoned:?}"
    );

    fixture.source.down.store(false, Ordering::SeqCst);
    fixture.source.gate.add_permits(2);
    fixture.key_for(KNOWN, at(40)).await.expect("prime");
    fixture.source.down.store(true, Ordering::SeqCst);
    fixture.key_for(KNOWN, at(400)).await.expect("stale");
    let refreshed = logged();
    assert!(
        matches!(refreshed.as_slice(), [line] if line.contains(&cause)),
        "{refreshed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dropped_first_fetch_still_delivers_the_key() {
    let fixture = Fixture::new(FakeSource::gated());
    let first = fixture.start(KNOWN, at(0)).await;
    first.abort();
    settle().await;
    let next = fixture.start(KNOWN, at(1)).await;
    fixture.source.gate.add_permits(1);
    next.await.expect("task").expect("key");
    assert_eq!(fixture.source.fetches(), 1);
}

#[tokio::test(start_paused = true)]
async fn concurrent_lookups_of_a_new_kid_share_one_fetch() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.gate.add_permits(1);
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    fixture.source.rotate();
    let first = fixture.start(ROTATED, at(60)).await;
    let second = fixture.start(ROTATED, at(61)).await;
    fixture.source.gate.add_permits(1);
    first.await.expect("task").expect("first");
    second.await.expect("task").expect("second");
    assert_eq!(fixture.source.fetches(), 2);
}

#[tokio::test(start_paused = true)]
async fn random_kids_that_hang_up_share_one_fetch_per_cooldown() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.gate.add_permits(1);
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    for index in 0..100 {
        let kid = format!("random-{index}");
        let lookup = fixture.key_for(&kid, at(40));
        assert!(tokio::time::timeout(at(1), lookup).await.is_err());
    }
    assert_eq!(fixture.source.fetches(), 2);
    fixture.set_time(at(65));
    fixture.source.gate.add_permits(2);
    settle().await;
    let late = fixture.key_for("random", at(94)).await;
    assert!(matches!(late, Err(VerificationError::UnknownKeyId)));
    assert_eq!(
        fixture.source.fetches(),
        2,
        "the cooldown counts from the end"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_fetch_answers_every_caller_the_same_and_blocks_retries() {
    let not_found = || VerificationError::JwksStatus(reqwest::StatusCode::NOT_FOUND);
    let fixture = Fixture::new(FakeSource::gated());
    *fixture.source.failure.lock().expect("failure") = not_found;
    fixture.source.down.store(true, Ordering::SeqCst);
    let leader = fixture.start(KNOWN, at(0)).await;
    let joined = fixture.start(KNOWN, at(1)).await;
    fixture.source.gate.add_permits(2);
    let mut answers = vec![leader.await.expect("task"), joined.await.expect("task")];
    for second in 2..31 {
        answers.push(fixture.key_for(KNOWN, at(second)).await);
    }
    for answer in answers {
        let error = answer.expect_err("the provider has no key set");
        assert!(error.is_misconfigured(), "{error:?}");
        assert_eq!(error.to_string(), not_found().to_string());
    }
    assert_eq!(fixture.source.fetches(), 1);
    fixture.source.down.store(false, Ordering::SeqCst);
    fixture.key_for(KNOWN, at(31)).await.expect("recovered");
}

#[tokio::test(start_paused = true)]
async fn a_panicking_fetch_answers_every_caller_and_the_next_one_works() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.panics.store(true, Ordering::SeqCst);
    let leader = fixture.start(KNOWN, at(0)).await;
    let joined = fixture.start(KNOWN, at(0)).await;
    fixture.source.gate.add_permits(2);
    for call in [leader, joined] {
        assert!(matches!(
            call.await.expect("task"),
            Err(VerificationError::Unavailable)
        ));
    }
    fixture.source.panics.store(false, Ordering::SeqCst);
    fixture.key_for(KNOWN, COOLDOWN).await.expect("recovered");
}

#[tokio::test(start_paused = true)]
async fn a_hanging_provider_holds_a_bounded_number_of_lookups_for_a_bounded_time() {
    let fixture = Fixture::new(FakeSource::gated());
    fixture.source.gate.add_permits(1);
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    let mut calls = Vec::new();
    for _ in 0..2 * MAX_WAITING_LOOKUPS {
        calls.push(fixture.start("missing", at(60)).await);
    }
    let waiting = calls.iter().filter(|call| !call.is_finished()).count();
    assert_eq!(
        waiting,
        MAX_WAITING_LOOKUPS + 1,
        "the joined and their leader"
    );
    let known = tokio::time::timeout(at(1), fixture.key_for(KNOWN, at(61))).await;
    assert!(matches!(known, Ok(Ok(_))), "known kid waited on the fetch");
    tokio::time::sleep(WAIT_LIMIT).await;
    for call in calls {
        assert!(call.is_finished(), "a lookup outlived the wait limit");
        assert!(matches!(
            call.await.expect("task"),
            Err(VerificationError::Unavailable)
        ));
    }
    assert_eq!(fixture.source.fetches(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_flood_during_a_hanging_fetch_logs_two_lines() {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(Warnings(Arc::clone(&warnings)));
    let _guard = baukit_test::capture_default(subscriber);
    let fixture = Fixture::new(FakeSource::gated());
    let mut calls = Vec::new();
    for _ in 0..2 * MAX_WAITING_LOOKUPS {
        calls.push(fixture.start(KNOWN, at(0)).await);
    }
    tokio::time::sleep(WAIT_LIMIT).await;
    for call in calls {
        assert!(call.await.expect("task").is_err());
    }
    for second in 10..30 {
        assert!(fixture.key_for(KNOWN, at(second)).await.is_err());
    }
    let logged = warnings.lock().expect("warnings");
    assert!(
        matches!(logged.as_slice(), [slow, overdue]
            if slow.contains("fetch is slow") && overdue.contains("past its limit")),
        "{logged:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_overdue_set_that_still_lands_is_as_old_as_its_fetch() {
    let fixture = Fixture::new(FakeSource::gated());
    let lookup = fixture.start(KNOWN, at(0)).await;
    fixture.set_time(at(200));
    fixture.source.gate.add_permits(2);
    lookup.await.expect("task").expect("late key");
    fixture
        .key_for(KNOWN, TTL - at(1))
        .await
        .expect("fresh key");
    assert_eq!(fixture.source.fetches(), 1);
    fixture.key_for(KNOWN, TTL).await.expect("refreshed key");
    assert_eq!(fixture.source.fetches(), 2, "the late set counts as new");
}

fn paused_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("runtime")
}

#[test]
fn lookups_recover_from_a_fetch_whose_runtime_is_no_longer_driven() {
    let fixture = Fixture::new(FakeSource::gated());
    let (stalled, driven) = (paused_runtime(), paused_runtime());
    let leader = stalled.block_on(fixture.start(KNOWN, at(0)));
    let joined = driven.block_on(async {
        tokio::time::timeout(WAIT_LIMIT * 2, fixture.key_for(KNOWN, at(0))).await
    });
    assert!(matches!(joined, Ok(Err(VerificationError::Unavailable))));
    let early = driven.block_on(fixture.key_for(KNOWN, COOLDOWN - at(1)));
    assert!(matches!(early, Err(VerificationError::Unavailable)));
    assert_eq!(fixture.source.fetches(), 1, "the cooldown still holds");

    fixture.source.rotate();
    fixture.source.gate.add_permits(3);
    let key = driven.block_on(fixture.key_for(ROTATED, COOLDOWN));
    assert!(key.is_ok(), "{key:?}");
    *fixture.source.set.lock().expect("set") = key_set(&[KNOWN]);
    assert!(stalled.block_on(leader).expect("task").is_err());
    stalled.block_on(settle());
    let kept = driven.block_on(fixture.key_for(ROTATED, COOLDOWN));
    assert!(kept.is_ok(), "the old fetch replaced the newer set");
    assert_eq!(fixture.source.fetches(), 2);
}

#[test]
fn a_fetch_that_ends_after_its_successor_changes_nothing() {
    let fixture = Fixture::new(FakeSource::gated());
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut slow = std::pin::pin!(fixture.key_for(KNOWN, at(0)));
    assert!(slow.as_mut().poll(&mut context).is_pending());

    fixture.source.rotate();
    fixture.source.gate.add_permits(2);
    let next = paused_runtime().block_on(async {
        tokio::time::timeout(WAIT_LIMIT * 2, fixture.key_for(ROTATED, COOLDOWN)).await
    });
    assert!(matches!(next, Ok(Ok(_))), "{next:?}");
    *fixture.source.set.lock().expect("set") = key_set(&[KNOWN]);
    assert!(slow.as_mut().poll(&mut context).is_ready());
    let kept = paused_runtime().block_on(fixture.key_for(ROTATED, COOLDOWN));
    assert!(kept.is_ok(), "the old fetch replaced the newer set");
}

#[test]
fn a_runtime_shutdown_lets_other_runtimes_fetch_at_once() {
    let fixture = Fixture::new(FakeSource::gated());
    let (ending, driven) = (paused_runtime(), paused_runtime());
    let leader = ending.block_on(fixture.start(KNOWN, at(0)));
    let joined = driven.block_on(fixture.start(KNOWN, at(0)));
    assert_eq!(fixture.free_waiting_permits(), MAX_WAITING_LOOKUPS - 1);
    drop(ending);
    driven.block_on(settle());
    assert_eq!(fixture.source.fetches(), 2);
    assert_eq!(fixture.free_waiting_permits(), MAX_WAITING_LOOKUPS);
    fixture.source.gate.add_permits(1);
    let answer = driven.block_on(joined).expect("task");
    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(fixture.source.fetches(), 2);
    assert_eq!(fixture.free_waiting_permits(), MAX_WAITING_LOOKUPS);
    drop(leader);
}

#[test]
fn a_lookup_without_a_tokio_runtime_fetches_in_the_caller() {
    let fixture = Fixture::new(FakeSource::open());
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut lookup = std::pin::pin!(fixture.key_for(KNOWN, at(0)));
    assert!(matches!(
        lookup.as_mut().poll(&mut context),
        std::task::Poll::Ready(Ok(_))
    ));
}

#[tokio::test]
async fn known_kid_survives_an_outage_within_the_grace_only() {
    let fixture = Fixture::new(FakeSource::open());
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    fixture.source.down.store(true, Ordering::SeqCst);
    let stale = TTL + at(1);
    assert!(fixture.key_for(KNOWN, stale).await.is_ok());
    assert!(fixture.key_for(KNOWN, stale + at(1)).await.is_ok());
    assert_eq!(
        fixture.source.fetches(),
        2,
        "stale refreshes respect the cooldown"
    );
    let expired = TTL + GRACE;
    assert!(fixture.key_for(KNOWN, expired).await.is_err());
}

#[tokio::test]
async fn refresh_after_the_ttl_replaces_the_set() {
    let fixture = Fixture::new(FakeSource::open());
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    fixture.key_for(KNOWN, TTL).await.expect("refresh");
    assert_eq!(fixture.source.fetches(), 2);
    fixture.key_for(KNOWN, TTL + at(1)).await.expect("fresh");
    assert_eq!(fixture.source.fetches(), 2);
}

#[test]
fn one_unparseable_key_does_not_drop_the_set() {
    let set: JwkSet = serde_json::from_value(serde_json::json!({
        "keys": [{"kid": "no-kty"}, {"kty": "RSA", "kid": "good", "n": "AQAB", "e": "AQAB"}, 7]
    }))
    .expect("tolerant parse");
    assert!(set.find("good").is_some());
    assert!(set.find("no-kty").is_none());
    assert!(serde_json::from_str::<JwkSet>(r#"{"keys": 1}"#).is_err());
}

#[derive(Clone, Debug)]
enum Step {
    Lookup { kid: u16, advance: u64 },
    Outage(bool),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => (any::<u16>(), 0..20_u64).prop_map(|(kid, advance)| Step::Lookup { kid, advance }),
        1 => any::<bool>().prop_map(Step::Outage),
    ]
}

proptest! {
    /// P-03: fetches per cooldown window stay bounded for any kid stream, and
    /// the known kid verifies throughout cooldowns and outages within the grace.
    /// Guards: baukit_auth::key_flight::Shared::cooling_down
    /// Mutant: crates/baukit-auth/src/key_flight.rs: `now, self.policy.cooldown)` -> `now, Duration::ZERO)`
    #[test]
    fn fetches_are_bounded_and_known_kids_keep_verifying(steps in prop::collection::vec(step(), 1..200)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
        runtime.block_on(async {
            let fixture = Fixture::new(FakeSource::open());
            let mut now = Duration::ZERO;
            fixture.key_for(KNOWN, now).await.expect("prime");
            let mut last_success = now;
            for step in steps {
                match step {
                    Step::Outage(down) => fixture.source.down.store(down, Ordering::SeqCst),
                    Step::Lookup { kid, advance } => {
                        now += Duration::from_secs(advance);
                        let kid = if kid % 4 == 0 { KNOWN.to_owned() } else { format!("k{kid}") };
                        let before = fixture.source.fetches();
                        let result = fixture.key_for(&kid, now).await;
                        if fixture.source.fetches() > before && !fixture.source.down.load(Ordering::SeqCst) {
                            last_success = now;
                        }
                        if kid == KNOWN && now < last_success + TTL + GRACE {
                            prop_assert!(result.is_ok(), "known kid failed at {now:?}");
                        }
                    }
                }
            }
            let windows = now.as_secs() / COOLDOWN.as_secs() + 1;
            prop_assert!(fixture.source.fetches() <= 1 + windows, "{} fetches over {windows} windows", fixture.source.fetches());
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn expired_set_during_an_outage_refetches_once_per_cooldown() {
    let fixture = Fixture::new(FakeSource::open());
    fixture.key_for(KNOWN, Duration::ZERO).await.expect("prime");
    fixture.source.down.store(true, Ordering::SeqCst);
    let expired = TTL + GRACE + Duration::from_secs(1);
    for offset in 0..5 {
        let now = expired + Duration::from_secs(offset);
        assert!(fixture.key_for(KNOWN, now).await.is_err());
    }
    assert_eq!(fixture.source.fetches(), 2);
}

#[tokio::test]
async fn a_ttl_shorter_than_the_cooldown_still_refreshes_on_expiry() {
    let config = crate::OidcConfig::new("https://issuer.example", "api")
        .expect("config")
        .with_jwks_cache_ttl(Duration::from_secs(1))
        .expect("ttl");
    let fixture = Fixture::with_policy(FakeSource::open(), JwksPolicy::from_config(&config));
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    fixture.key_for(KNOWN, at(2)).await.expect("stale");
    assert_eq!(fixture.source.fetches(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn fresh_cache_hit_after_cooldown_skips_fetch_records_metrics() {
    use metrics_util::debugging::DebuggingRecorder;

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);

    let fixture = Fixture::new(FakeSource::open());
    fixture.key_for(KNOWN, at(0)).await.expect("prime");
    fixture
        .key_for(KNOWN, COOLDOWN + at(1))
        .await
        .expect("fresh hit past cooldown");
    assert_eq!(fixture.source.fetches(), 1);

    let metrics = snapshotter.snapshot().into_vec();
    let counted: std::collections::BTreeSet<Vec<String>> = metrics
        .iter()
        .filter(|(key, _, _, _)| key.key().name() == "auth_key_cache_requests_total")
        .map(|(key, _, _, _)| {
            key.key()
                .labels()
                .map(|label| format!("{}={}", label.key(), label.value()))
                .collect()
        })
        .collect();
    let expected = ["fetched", "fresh"]
        .map(|result| vec!["source=oidc".to_owned(), format!("result={result}")]);
    assert_eq!(counted, expected.into());
}

#[test]
fn key_source_debug_renders_static_and_http_uri() {
    let static_source = KeySource::Static(Arc::new(key_set(&[KNOWN])));
    assert_eq!(format!("{static_source:?}"), "static");

    let client = baukit_egress::GuardedClient::new("oidc", baukit_egress::EgressOptions::default())
        .expect("client");
    let uri = Url::parse("https://issuer.example/.well-known/jwks.json").expect("uri");
    let http_source = KeySource::Http(Arc::new(HttpKeySource {
        client,
        jwks_uri: uri.clone(),
    }));
    assert_eq!(format!("{http_source:?}"), format!("{uri:?}"));
}

fn make_jwk(
    kty: &str,
    crv: &str,
    x: &str,
    y: &str,
    key_use: Option<&str>,
    key_ops: Option<&[&str]>,
    alg: Option<&str>,
) -> Jwk {
    serde_json::from_value(serde_json::json!({
        "kty": kty, "crv": crv, "x": x, "y": y,
        "use": key_use, "key_ops": key_ops, "alg": alg,
    }))
    .expect("jwk")
}

#[test]
fn jwk_verify_validates_ecdsa_signatures_and_rejects_mismatched_key_types() {
    use aws_lc_rs::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
    };

    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).expect("key");
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).expect("pair");
    let uncompressed = pair.public_key().as_ref();
    let x = URL_SAFE_NO_PAD.encode(&uncompressed[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&uncompressed[33..65]);
    let message = b"header.payload";
    let valid_sig = pair.sign(&rng, message).expect("sign");

    let good = make_jwk(
        "EC",
        "P-256",
        &x,
        &y,
        Some("sig"),
        Some(&["verify"]),
        Some("ES256"),
    );
    assert!(
        good.verify(SigningAlgorithm::Es256, message, valid_sig.as_ref())
            .is_ok()
    );

    let mut bad_sig = valid_sig.as_ref().to_vec();
    bad_sig[0] ^= 0xff;
    assert!(matches!(
        good.verify(SigningAlgorithm::Es256, message, &bad_sig),
        Err(VerificationError::InvalidSignature)
    ));

    for mismatched in [
        make_jwk("RSA", "P-256", &x, &y, None, None, None),
        make_jwk("EC", "P-384", &x, &y, None, None, None),
    ] {
        assert!(matches!(
            mismatched.verify(SigningAlgorithm::Es256, message, valid_sig.as_ref()),
            Err(VerificationError::KeyAlgorithmMismatch)
        ));
    }
}

#[test]
fn jwk_verify_rejects_unusable_key_metadata_and_wrong_eddsa_curves() {
    let x = URL_SAFE_NO_PAD.encode([1_u8; 32]);
    let y = URL_SAFE_NO_PAD.encode([2_u8; 32]);
    let sig = [0_u8; 64];

    for unusable in [
        make_jwk(
            "EC",
            "P-256",
            &x,
            &y,
            Some("enc"),
            Some(&["verify"]),
            Some("ES256"),
        ),
        make_jwk(
            "EC",
            "P-256",
            &x,
            &y,
            Some("sig"),
            Some(&["sign"]),
            Some("ES256"),
        ),
        make_jwk(
            "EC",
            "P-256",
            &x,
            &y,
            Some("sig"),
            Some(&["verify"]),
            Some("ES384"),
        ),
    ] {
        assert!(matches!(
            unusable.verify(SigningAlgorithm::Es256, b"msg", &sig),
            Err(VerificationError::KeyNotUsable)
        ));
    }

    for bad_eddsa in [
        make_jwk("OKP", "Ed448", &x, &y, None, None, None),
        make_jwk("RSA", "Ed25519", &x, &y, None, None, None),
    ] {
        assert!(matches!(
            bad_eddsa.verify(SigningAlgorithm::EdDsa, b"msg", &sig),
            Err(VerificationError::KeyAlgorithmMismatch)
        ));
    }
}

#[cfg(feature = "trace-validation")]
#[path = "trace_tests.rs"]
mod trace_tests;
