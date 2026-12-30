use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use baukit_resilience::ManualClock;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use proptest::prelude::*;
use tokio::{sync::watch, task::JoinHandle};

use super::*;
use crate::key_flight::MAX_WAITING_LOOKUPS;

const FRESH_FOR: Duration = Duration::from_secs(300);
const STALE_FOR: Duration = Duration::from_secs(3600);
const COOLDOWN: Duration = Duration::from_secs(10);

type Keys = BTreeMap<String, u32>;

#[derive(Default)]
struct ScriptedSource {
    keys: Mutex<Option<Keys>>,
    fetches: AtomicUsize,
    panic_next: AtomicBool,
    held: watch::Sender<bool>,
}

impl ScriptedSource {
    fn serve(&self, keys: Option<&[(&str, u32)]>) {
        let keys = keys.map(|keys| {
            keys.iter()
                .map(|(id, key)| ((*id).to_owned(), *key))
                .collect()
        });
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = keys;
    }

    /// While held, no fetch ends.
    fn hold(&self, held: bool) {
        self.held.send_replace(held);
    }

    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

impl KeySource for Arc<ScriptedSource> {
    type Set = Keys;
    type Error = &'static str;

    fn fetch(&self) -> impl Future<Output = Result<Keys, &'static str>> + Send {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        assert!(
            !self.panic_next.swap(false, Ordering::SeqCst),
            "scripted fetch panic"
        );
        let mut held = self.held.subscribe();
        async move {
            held.wait_for(|held| !held).await.map_err(|_| "closed")?;
            let keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
            keys.clone().ok_or("down")
        }
    }
}

type TestCache = KeySetCache<Arc<ScriptedSource>, Arc<ManualClock>>;

fn cache(source: &Arc<ScriptedSource>, clock: &Arc<ManualClock>) -> TestCache {
    cache_with_cooldown(source, clock, COOLDOWN)
}

fn cache_with_cooldown(
    source: &Arc<ScriptedSource>,
    clock: &Arc<ManualClock>,
    cooldown: Duration,
) -> TestCache {
    let policy = StalePolicy::new(FRESH_FOR, STALE_FOR, cooldown);
    KeySetCache::with_clock(Arc::clone(source), policy, "test", Arc::clone(clock))
}

async fn settle(cache: &TestCache) {
    for _ in 0..100 {
        if !cache.is_refreshing() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("background refresh did not finish");
}

/// Starts a lookup and lets it run until it finishes or waits on a fetch.
async fn start(
    cache: &TestCache,
    id: String,
) -> JoinHandle<Result<u32, KeyLookupError<&'static str>>> {
    let cache = cache.clone();
    let call = tokio::spawn(async move { cache.key_for(&id).await });
    tokio::time::sleep(Duration::from_millis(1)).await;
    call
}

#[tokio::test(start_paused = true)]
async fn concurrent_lookups_of_a_rotated_key_all_get_it() {
    let source = Arc::new(ScriptedSource::default());
    let cache = cache(&source, &Arc::new(ManualClock::new()));
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.expect("prime");

    source.serve(Some(&[("a", 1), ("rotated", 2)]));
    source.hold(true);
    let mut calls = Vec::new();
    for _ in 0..3 {
        calls.push(start(&cache, "rotated".to_owned()).await);
    }
    source.hold(false);
    for call in calls {
        assert_eq!(call.await.expect("task").ok(), Some(2));
    }
    assert_eq!(source.fetches(), 2);
}

#[tokio::test(start_paused = true)]
async fn random_ids_that_hang_up_cost_one_fetch_per_cooldown() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.expect("prime");

    source.hold(true);
    for index in 0..20 {
        start(&cache, format!("random-{index}")).await.abort();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(source.fetches(), 2);
    source.hold(false);
    settle(&cache).await;
    clock.advance(COOLDOWN - Duration::from_secs(1));
    assert!(matches!(
        cache.key_for("random").await,
        Err(KeyLookupError::UnknownKeyId)
    ));
    assert_eq!(source.fetches(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_hanging_source_holds_a_bounded_number_of_lookups_for_a_bounded_time() {
    let source = Arc::new(ScriptedSource::default());
    let cache = cache(&source, &Arc::new(ManualClock::new()));
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.expect("prime");

    source.hold(true);
    let mut calls = Vec::new();
    for index in 0..2 * MAX_WAITING_LOOKUPS {
        calls.push(start(&cache, format!("random-{index}")).await);
    }
    let waiting = calls.iter().filter(|call| !call.is_finished()).count();
    assert_eq!(
        waiting,
        MAX_WAITING_LOOKUPS + 1,
        "the joined and their leader"
    );
    let known = tokio::time::timeout(Duration::from_millis(1), cache.key_for("a")).await;
    assert!(matches!(known, Ok(Ok(1))));
    tokio::time::sleep(FETCH_WAIT_LIMIT).await;
    for call in calls {
        assert!(call.is_finished(), "a lookup outlived the wait limit");
        assert!(matches!(
            call.await.expect("task"),
            Err(KeyLookupError::Unavailable { .. })
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_good_fetch_ends_the_cooldown_of_its_own_timeout() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache_with_cooldown(&source, &clock, FETCH_WAIT_LIMIT * 4);
    source.serve(Some(&[("a", 1)]));
    source.hold(true);
    let first = start(&cache, "a".to_owned()).await;
    clock.advance(FETCH_WAIT_LIMIT);
    assert!(matches!(
        cache.key_for("a").await,
        Err(KeyLookupError::Unavailable { .. })
    ));
    source.hold(false);
    assert_eq!(first.await.expect("task").ok(), Some(1));

    source.serve(Some(&[("a", 1), ("rotated", 2)]));
    assert_eq!(cache.key_for("rotated").await.ok(), Some(2));
    assert_eq!(source.fetches(), 2);
}

#[tokio::test]
async fn known_ids_survive_an_outage_until_the_stale_window_ends() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    source.serve(Some(&[("a", 1)]));
    assert_eq!(cache.key_for("a").await.ok(), Some(1));
    assert_eq!(cache.key_for("a").await.ok(), Some(1));
    assert_eq!(source.fetches(), 1);

    source.serve(None);
    clock.advance(FRESH_FOR);
    assert_eq!(cache.key_for("a").await.ok(), Some(1));
    settle(&cache).await;
    assert_eq!(source.fetches(), 2, "one background refresh");
    assert!(matches!(
        cache.key_for("b").await,
        Err(KeyLookupError::UnknownKeyId)
    ));
    assert_eq!(source.fetches(), 2, "unknown id respects the cooldown");

    clock.advance(STALE_FOR);
    assert!(matches!(
        cache.key_for("a").await,
        Err(KeyLookupError::Fetch("down"))
    ));
    assert!(matches!(
        cache.key_for("a").await,
        Err(KeyLookupError::Unavailable { .. })
    ));
}

#[tokio::test]
async fn a_refused_lookup_names_the_rest_of_the_cooldown() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    assert!(cache.key_for("a").await.is_err());

    let passed = Duration::from_secs(3);
    clock.advance(passed);
    assert!(matches!(
        cache.key_for("a").await,
        Err(KeyLookupError::Unavailable { retry_after }) if retry_after == COOLDOWN - passed
    ));
}

#[tokio::test]
async fn the_cooldown_of_an_unknown_id_does_not_delay_the_refresh_of_a_known_one() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache_with_cooldown(&source, &clock, FRESH_FOR * 2);
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.expect("prime");
    assert!(cache.key_for("missing").await.is_err());
    assert_eq!(source.fetches(), 2);

    clock.advance(FRESH_FOR);
    assert_eq!(cache.key_for("a").await.ok(), Some(1));
    settle(&cache).await;
    assert_eq!(source.fetches(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_fetch_that_replaces_an_overdue_one_stops_it() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    source.hold(true);
    start(&cache, "a".to_owned()).await;
    clock.advance(FETCH_WAIT_LIMIT);
    start(&cache, "a".to_owned()).await;
    assert_eq!(source.fetches(), 2);
    assert_eq!(source.held.receiver_count(), 1, "one fetch is still open");
}

#[tokio::test]
async fn a_panicking_background_refresh_does_not_block_later_refreshes() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.ok();

    source.panic_next.store(true, Ordering::SeqCst);
    clock.advance(FRESH_FOR);
    assert_eq!(cache.key_for("a").await.ok(), Some(1));
    settle(&cache).await;

    source.serve(Some(&[("a", 1), ("rotated", 2)]));
    clock.advance(COOLDOWN);
    assert_eq!(cache.key_for("rotated").await.ok(), Some(2));
}

#[tokio::test]
async fn unknown_ids_refresh_once_and_are_negatively_cached() {
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.ok();

    source.serve(Some(&[("a", 1), ("rotated", 2)]));
    assert_eq!(cache.key_for("rotated").await.ok(), Some(2));
    assert_eq!(source.fetches(), 2);

    clock.advance(COOLDOWN);
    for _ in 0..3 {
        assert!(matches!(
            cache.key_for("missing").await,
            Err(KeyLookupError::UnknownKeyId)
        ));
    }
    assert_eq!(source.fetches(), 3);

    clock.advance(COOLDOWN);
    assert!(cache.key_for("missing").await.is_err());
    assert_eq!(source.fetches(), 3, "still known to be unknown");
    clock.advance(UNKNOWN_KEY_TTL - COOLDOWN);
    assert!(cache.key_for("missing").await.is_err());
    assert_eq!(source.fetches(), 4);
}

#[test]
fn unknown_key_cache_has_a_hard_entry_bound() {
    let mut keys = UnknownKeys::default();
    let now = Instant::now();
    for index in 0..=MAX_UNKNOWN_KEYS {
        keys.remember(&format!("unknown-{index}"), now);
    }
    assert_eq!(keys.entries.len(), MAX_UNKNOWN_KEYS);
    assert!(keys.contains("unknown-128", now));
    assert!(!keys.contains("unknown-128", now + UNKNOWN_KEY_TTL));
}

#[tokio::test]
async fn lookups_are_counted_with_the_static_source_label() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let source = Arc::new(ScriptedSource::default());
    let clock = Arc::new(ManualClock::new());
    let cache = cache(&source, &clock);
    let guard = metrics::set_default_local_recorder(&recorder);
    source.serve(None);
    for _ in 0..2 {
        assert!(cache.key_for("a").await.is_err());
    }
    clock.advance(COOLDOWN);
    source.serve(Some(&[("a", 1)]));
    cache.key_for("a").await.ok();
    cache.key_for("a").await.ok();
    drop(guard);
    let mut counts = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .map(|(key, _, _, value)| {
            let labels = key
                .key()
                .labels()
                .map(|label| format!("{}={}", label.key(), label.value()))
                .collect::<Vec<_>>()
                .join(",");
            let count = match value {
                DebugValue::Counter(count) => count,
                _ => 0,
            };
            (format!("{}{{{labels}}}", key.key().name()), count)
        })
        .collect::<Vec<_>>();
    counts.sort();
    assert_eq!(
        counts,
        [
            (
                "auth_key_cache_requests_total{source=test,result=failed}".to_owned(),
                2
            ),
            (
                "auth_key_cache_requests_total{source=test,result=fetched}".to_owned(),
                1
            ),
            (
                "auth_key_cache_requests_total{source=test,result=fresh}".to_owned(),
                1
            ),
        ]
    );
}

const KEY_IDS: [&str; 3] = ["a", "b", "c"];
const LONGEST_FETCH: Duration = FETCH_WAIT_LIMIT.saturating_sub(Duration::from_secs(1));

type Lookup = JoinHandle<Result<u32, KeyLookupError<&'static str>>>;

#[derive(Clone, Debug)]
enum Step {
    Start(usize),
    Cancel(prop::sample::Index),
    Finish(Option<[bool; KEY_IDS.len()]>),
    Advance(Duration),
}

fn step() -> impl Strategy<Value = Step> {
    let near = |end: Duration| end.as_secs() - 12..end.as_secs() + 12;
    let seconds = prop_oneof![
        6 => 1_u64..12,
        1 => near(FRESH_FOR),
        1 => near(FRESH_FOR + STALE_FOR),
    ];
    prop_oneof![
        4 => (0..KEY_IDS.len()).prop_map(Step::Start),
        2 => any::<prop::sample::Index>().prop_map(Step::Cancel),
        2 => any::<Option<[bool; KEY_IDS.len()]>>().prop_map(Step::Finish),
        3 => seconds.prop_map(|seconds| Step::Advance(Duration::from_secs(seconds))),
    ]
}

/// What lookups may rely on, computed only from fetches that ended.
#[derive(Default)]
struct Ended {
    set: Option<(Keys, Duration)>,
    at: Option<Duration>,
    failed: Option<Duration>,
    unknown_id: Option<Duration>,
    answered_unknown: BTreeMap<&'static str, Duration>,
}

impl Ended {
    fn usable(&self, now: Duration) -> Option<(&Keys, bool)> {
        let (keys, fetched_at) = self.set.as_ref()?;
        let age = now - *fetched_at;
        (age < FRESH_FOR + STALE_FOR).then_some((keys, age < FRESH_FOR))
    }
}

struct Schedule {
    source: Arc<ScriptedSource>,
    clock: Arc<ManualClock>,
    cache: TestCache,
    now: Duration,
    ended: Ended,
    /// Start and key id of the running fetch, and whether it looks for a new id.
    running: Option<(Duration, &'static str, bool)>,
    waiting: Vec<(&'static str, Lookup)>,
}

impl Schedule {
    fn new() -> Self {
        let source = Arc::new(ScriptedSource::default());
        source.hold(true);
        let clock = Arc::new(ManualClock::new());
        Self {
            cache: cache(&source, &clock),
            source,
            clock,
            now: Duration::ZERO,
            ended: Ended::default(),
            running: None,
            waiting: Vec::new(),
        }
    }

    async fn run(&mut self, step: &Step) -> Result<(), TestCaseError> {
        match step {
            Step::Start(id) => self.start(KEY_IDS[*id]).await?,
            Step::Cancel(pick) if !self.waiting.is_empty() => {
                let (_, call) = self.waiting.swap_remove(pick.index(self.waiting.len()));
                call.abort();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Step::Finish(served) => self.finish(*served).await?,
            Step::Advance(by) => {
                let by = *by;
                let fetch_ends_in_time = self
                    .running
                    .is_none_or(|(started, ..)| self.now + by <= started + LONGEST_FETCH);
                if fetch_ends_in_time {
                    self.now += by;
                    self.clock.advance(by);
                }
            }
            Step::Cancel(_) => {}
        }
        prop_assert_eq!(self.cache.is_refreshing(), self.running.is_some());
        Ok(())
    }

    async fn start(&mut self, id: &'static str) -> Result<(), TestCaseError> {
        let before = self.source.fetches();
        let call = start(&self.cache, id.to_owned()).await;
        let usable = self.ended.usable(self.now);
        let key = usable.and_then(|(keys, _)| keys.get(id).copied());
        if self.source.fetches() > before {
            prop_assert!(self.running.is_none(), "two fetches at once");
            prop_assert!(!self.cools_down(self.ended.failed), "retried too early");
            let wants_new_id = usable.is_some() && key.is_none();
            if wants_new_id {
                prop_assert!(
                    !self.cools_down(self.ended.unknown_id),
                    "searched too early"
                );
            }
            let is_fresh = usable.is_some_and(|(_, fresh)| fresh);
            prop_assert!(wants_new_id || !is_fresh, "refreshed a fresh key");
            self.running = Some((self.now, id, wants_new_id));
        }
        if !call.is_finished() {
            prop_assert!(key.is_none(), "a known key waited");
            prop_assert!(self.running.is_some(), "a lookup waits and nobody fetches");
            self.waiting.push((id, call));
            return Ok(());
        }
        let answer = call.await?;
        if key.is_some() {
            prop_assert_eq!(answer.ok(), key);
            return Ok(());
        }
        let answered_before = self
            .ended
            .answered_unknown
            .get(id)
            .is_some_and(|at| self.now - *at < UNKNOWN_KEY_TTL);
        prop_assert!(
            self.cools_down(self.ended.at) || answered_before,
            "no ended fetch explains {answer:?}"
        );
        Ok(())
    }

    fn cools_down(&self, since: Option<Duration>) -> bool {
        since.is_some_and(|since| self.now - since < COOLDOWN)
    }

    async fn finish(&mut self, served: Option<[bool; KEY_IDS.len()]>) -> Result<(), TestCaseError> {
        let Some((_, leader, wants_new_id)) = self.running.take() else {
            return Ok(());
        };
        let keys = served.map(|served| {
            KEY_IDS
                .into_iter()
                .zip(0..)
                .zip(served)
                .filter_map(|(key, is_served)| is_served.then_some(key))
                .collect::<Vec<_>>()
        });
        self.source.serve(keys.as_deref());
        self.source.hold(false);
        tokio::time::sleep(Duration::from_millis(1)).await;
        self.source.hold(true);
        self.ended.at = Some(self.now);
        if let Some(keys) = keys {
            let keys: Keys = keys
                .into_iter()
                .map(|(id, key)| (id.to_owned(), key))
                .collect();
            if wants_new_id || !keys.contains_key(leader) {
                self.ended.unknown_id = Some(self.now);
            }
            self.ended.set = Some((keys, self.now));
            self.ended.failed = None;
        } else {
            self.ended.failed = Some(self.now);
        }
        let fetched = self.ended.failed.is_none();
        for (id, call) in std::mem::take(&mut self.waiting) {
            prop_assert!(call.is_finished(), "a lookup outlived its fetch");
            let answer = call.await?;
            if fetched {
                let set = self.ended.set.as_ref();
                let key = set.and_then(|(keys, _)| keys.get(id).copied());
                if key.is_none() {
                    prop_assert!(matches!(answer, Err(KeyLookupError::UnknownKeyId)));
                    self.ended.answered_unknown.insert(id, self.now);
                }
                prop_assert_eq!(answer.ok(), key);
            } else {
                prop_assert!(answer.is_err());
            }
        }
        Ok(())
    }
}

proptest! {
    /// Lookups may hang up at any time. Only a fetch that ended starts a cooldown or the
    /// lifetime of a set, and both count from its end.
    #[test]
    fn only_ended_fetches_count(steps in prop::collection::vec(step(), 1..80)) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()?;
        runtime.block_on(async {
            let mut schedule = Schedule::new();
            for step in &steps {
                schedule.run(step).await?;
            }
            Ok::<_, TestCaseError>(())
        })?;
    }
}
