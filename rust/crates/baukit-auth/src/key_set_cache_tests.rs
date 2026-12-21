use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use baukit_resilience::ManualClock;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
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
    source.serve(Some(&[("a", 1)]));
    let guard = metrics::set_default_local_recorder(&recorder);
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
