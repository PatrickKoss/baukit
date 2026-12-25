//! What dropped calls leave behind in a `StaleCache`, over generated schedules.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use baukit_resilience::{
    CacheRead, Clock, Freshness, ManualClock, StaleCache, StaleCacheError, StalePolicy,
};
use proptest::prelude::*;
use tokio::sync::oneshot;

const FRESH: Duration = Duration::from_secs(20);
const STALE: Duration = Duration::from_secs(40);
const COOLDOWN: Duration = Duration::from_secs(5);
const MAX_ADVANCE_SECS: u64 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Down;

type FetchResult = Result<u32, Down>;
type Answer = Result<CacheRead<u32>, StaleCacheError<Down>>;
type Call<'a> = Pin<Box<dyn Future<Output = Answer> + 'a>>;
type Cache = StaleCache<u32, Arc<ManualClock>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Get,
    Force,
}

#[derive(Clone, Debug)]
enum Step {
    Start(Kind),
    Finish { ok: bool },
    Cancel(prop::sample::Index),
    Advance(u64),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::Start(Kind::Get)),
        2 => Just(Step::Start(Kind::Force)),
        2 => any::<bool>().prop_map(|ok| Step::Finish { ok }),
        2 => any::<prop::sample::Index>().prop_map(Step::Cancel),
        2 => (1..=MAX_ADVANCE_SECS).prop_map(Step::Advance),
    ]
}

struct Running {
    kind: Kind,
    answer: oneshot::Sender<FetchResult>,
}

/// Holds every fetch until the test ends it. A dropped call closes its channel.
#[derive(Default)]
struct HeldSource {
    running: RefCell<Option<Running>>,
    started: Cell<usize>,
    overlapped: Cell<bool>,
}

impl HeldSource {
    fn is_running(&self) -> bool {
        self.running
            .borrow()
            .as_ref()
            .is_some_and(|running| !running.answer.is_closed())
    }

    fn fetch(&self, kind: Kind) -> impl Future<Output = FetchResult> + use<> {
        if self.is_running() {
            self.overlapped.set(true);
        }
        let (answer, answered) = oneshot::channel();
        self.running.replace(Some(Running { kind, answer }));
        self.started.set(self.started.get() + 1);
        async move { answered.await.unwrap_or(Err(Down)) }
    }

    fn end(&self, result: FetchResult) -> Option<Kind> {
        let running = self.running.take()?;
        running.answer.send(result).ok().map(|()| running.kind)
    }
}

/// What the callers may rely on, computed only from fetches that ended.
#[derive(Default)]
struct Ended {
    value: Option<(u32, Instant)>,
    failed: Option<Instant>,
    forced: Option<Instant>,
}

impl Ended {
    fn cached(&self, now: Instant) -> Option<(u32, Freshness)> {
        let (value, fetched_at) = self.value?;
        let age = now.duration_since(fetched_at);
        if age < FRESH {
            Some((value, Freshness::Fresh))
        } else {
            (age < FRESH + STALE).then_some((value, Freshness::Stale))
        }
    }

    fn cooldown(&self, kind: Kind, now: Instant) -> Option<Duration> {
        let since = match kind {
            Kind::Get => self.failed,
            Kind::Force => self.failed.max(self.forced),
        }?;
        (since + COOLDOWN)
            .checked_duration_since(now)
            .filter(|left| !left.is_zero())
    }
}

struct Schedule<'a> {
    cache: &'a Cache,
    source: &'a HeldSource,
    clock: &'a ManualClock,
    ended: Ended,
    waiting: Vec<(Kind, Call<'a>)>,
    fetched_values: u32,
}

impl<'a> Schedule<'a> {
    fn run(&mut self, step: &Step) -> Result<(), TestCaseError> {
        match step {
            Step::Start(kind) => self.start(*kind)?,
            Step::Finish { ok } => {
                self.finish(*ok);
                self.poll_waiting()?;
            }
            Step::Cancel(pick) => {
                if !self.waiting.is_empty() {
                    drop(self.waiting.remove(pick.index(self.waiting.len())));
                    self.poll_waiting()?;
                }
            }
            Step::Advance(seconds) => self.clock.advance(Duration::from_secs(*seconds)),
        }
        prop_assert!(!self.source.overlapped.get(), "two fetches at once");
        prop_assert!(
            self.waiting.is_empty() || self.source.is_running(),
            "calls wait and nobody fetches"
        );
        Ok(())
    }

    fn start(&mut self, kind: Kind) -> Result<(), TestCaseError> {
        let (cache, source) = (self.cache, self.source);
        let mut call: Call<'a> = match kind {
            Kind::Get => Box::pin(cache.get_or_refresh(move || source.fetch(kind))),
            Kind::Force => Box::pin(cache.force_refresh(move || source.fetch(kind))),
        };
        let was_running = source.is_running();
        match self.poll(&mut call)? {
            Poll::Pending => self.waiting.push((kind, call)),
            Poll::Ready(answer) => {
                self.check(kind, &answer)?;
                let now = self.clock.instant();
                let is_backed = match kind {
                    Kind::Get => {
                        was_running
                            || matches!(self.ended.cached(now), Some((_, Freshness::Fresh)))
                            || self.ended.cooldown(kind, now).is_some()
                    }
                    Kind::Force => self.ended.cooldown(kind, now).is_some(),
                };
                prop_assert!(is_backed, "no ended fetch explains {answer:?}");
            }
        }
        Ok(())
    }

    fn finish(&mut self, ok: bool) {
        let value = self.fetched_values + 1;
        let Some(kind) = self.source.end(if ok { Ok(value) } else { Err(Down) }) else {
            return;
        };
        let now = self.clock.instant();
        if kind == Kind::Force {
            self.ended.forced = Some(now);
        }
        if ok {
            self.fetched_values = value;
            self.ended.value = Some((value, now));
            self.ended.failed = None;
        } else {
            self.ended.failed = Some(now);
        }
    }

    fn poll_waiting(&mut self) -> Result<(), TestCaseError> {
        for (kind, mut call) in std::mem::take(&mut self.waiting) {
            match self.poll(&mut call)? {
                Poll::Pending => self.waiting.push((kind, call)),
                Poll::Ready(answer) => self.check(kind, &answer)?,
            }
        }
        Ok(())
    }

    fn poll(&self, call: &mut Call<'a>) -> Result<Poll<Answer>, TestCaseError> {
        let started = self.source.started.get();
        let answer = call.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        if self.source.started.get() > started {
            prop_assert_eq!(
                self.ended.cooldown(Kind::Get, self.clock.instant()),
                None,
                "a fetch started during the cooldown"
            );
        }
        Ok(answer)
    }

    fn check(&self, kind: Kind, answer: &Answer) -> Result<(), TestCaseError> {
        let now = self.clock.instant();
        let cached = self.ended.cached(now);
        match answer {
            Ok(read) if read.freshness == Freshness::Fetched => {
                prop_assert_eq!(self.ended.value, Some((read.value, now)));
            }
            Ok(read) => {
                prop_assert_eq!(cached, Some((read.value, read.freshness)));
                prop_assert!(!read.refresh_failed || self.ended.failed == Some(now));
            }
            Err(StaleCacheError::Fetch(Down)) => {
                prop_assert_eq!((cached, self.ended.failed), (None, Some(now)));
            }
            Err(StaleCacheError::CoolingDown { retry_after }) => {
                prop_assert_eq!(cached, None);
                prop_assert_eq!(self.ended.cooldown(kind, now), Some(*retry_after));
            }
        }
        Ok(())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Only a fetch that ended starts a cooldown or a lifetime, and both count from its end.
    /// A dropped call hands the fetch to a waiting one and blocks nobody.
    #[test]
    fn only_ended_fetches_count(steps in prop::collection::vec(step(), 1..80)) {
        let clock = Arc::new(ManualClock::new());
        let cache = StaleCache::with_clock(
            StalePolicy::new(FRESH, STALE, COOLDOWN),
            Arc::clone(&clock),
        );
        let source = HeldSource::default();
        let mut schedule = Schedule {
            cache: &cache,
            source: &source,
            clock: &clock,
            ended: Ended::default(),
            waiting: Vec::new(),
            fetched_values: 0,
        };
        for step in &steps {
            schedule.run(step)?;
        }
    }
}
