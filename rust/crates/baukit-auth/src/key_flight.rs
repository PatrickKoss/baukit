//! The one running key fetch that all lookups of a signing-key cache share.
//!
//! A fetch runs in its own task, so a lookup that is dropped does not stop it.
//! Lookups that need its result join it, at most [`MAX_WAITING_LOOKUPS`] at a
//! time, and stop waiting after [`FetchPolicy::wait_limit`]. A fetch that runs
//! longer counts as failed, and the next one replaces it.

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use baukit_core::clock::Clock;
use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::AbortHandle,
};
use tracing::Instrument as _;

use crate::kernels::jwks_refresh_allowed;

/// Lookups that may wait for one fetch. A quarter of the default concurrency
/// limit of baukit-http, so a provider that hangs cannot take every request
/// permit, and enough for the requests that arrive during a cold start.
pub(crate) const MAX_WAITING_LOOKUPS: usize = 256;

const AUTH_KEY_CACHE_REQUESTS_TOTAL: &str = "auth_key_cache_requests_total";

/// Label value of `auth_key_cache_requests_total{result}`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LookupResult {
    Fresh,
    Stale,
    Fetched,
    Failed,
}

impl LookupResult {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Fetched => "fetched",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn record(self, metric_source: &'static str) {
        metrics::counter!(
            AUTH_KEY_CACHE_REQUESTS_TOTAL,
            "source" => baukit_telemetry::MetricLabel::fixed(metric_source).as_label(),
            "result" => self.as_str()
        )
        .increment(1);
    }
}

/// Where key sets come from.
pub(crate) trait FetchSet: Send + Sync + 'static {
    type Set: Send + Sync + 'static;
    /// Every lookup that needed the fetch gets a clone.
    type Failure: Clone + Send + Sync + 'static;

    fn fetch(&self) -> impl Future<Output = Result<Self::Set, Self::Failure>> + Send;

    fn has_key(set: &Self::Set, key_id: &str) -> bool;
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FetchPolicy {
    pub(crate) fresh_for: Duration,
    pub(crate) stale_for: Duration,
    pub(crate) cooldown: Duration,
    /// How long a lookup waits, and how long a fetch may run before another
    /// one may replace it.
    pub(crate) wait_limit: Duration,
    /// Whether a good fetch for a key id that the provider publishes starts the
    /// cooldown too, and not only one for an unknown key id.
    pub(crate) known_ids_start_cooldown: bool,
    /// Whether the lookup that finds a stale key returns it before the refresh ends.
    pub(crate) refresh_in_background: bool,
}

/// Why a lookup got no set with its key.
#[derive(Clone, Debug)]
pub(crate) enum Miss<F> {
    /// The current set does not have the key id.
    Unknown {
        /// This lookup waited for the set, so the answer is new.
        fetched: bool,
    },
    /// The last fetch failed. `None` when it panicked or ran past its limit.
    Failed {
        failure: Option<F>,
        retry_after: Duration,
    },
    /// The running fetch has too many waiting lookups or did not end in time.
    Busy { retry_after: Duration },
}

#[derive(Debug)]
struct Landing<S: FetchSet>(Result<Arc<S::Set>, Option<S::Failure>>);

impl<S: FetchSet> Clone for Landing<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// The channel closes without a value when the fetch was cancelled.
type Arrival<S> = watch::Receiver<Option<Landing<S>>>;

struct Snapshot<S: FetchSet> {
    set: Arc<S::Set>,
    fetched_at: Duration,
}

struct Attempt<F> {
    at: Duration,
    outcome: Outcome<F>,
}

enum Outcome<F> {
    Fetched,
    Failed(Option<F>),
}

struct Running<S: FetchSet> {
    started: Duration,
    arrival: Arrival<S>,
    task: Option<AbortHandle>,
    /// Whether a lookup that this fetch turned away was logged.
    refused: bool,
}

struct State<S: FetchSet> {
    snapshot: Option<Snapshot<S>>,
    last_attempt: Option<Attempt<S::Failure>>,
    running: Option<Running<S>>,
    /// A fetch that ran past its limit and has no successor yet.
    overdue: Option<AbortHandle>,
    /// Number of the newest fetch. Older ones may no longer change the state.
    newest: u64,
}

struct Shared<S: FetchSet, C> {
    source: S,
    clock: C,
    origin: Instant,
    policy: FetchPolicy,
    metric_source: &'static str,
    waiting: Arc<Semaphore>,
    state: Mutex<State<S>>,
}

enum Lookup<S: FetchSet, C: Clock> {
    Fresh(Arc<S::Set>),
    Stale(Arc<S::Set>),
    Miss(Miss<S::Failure>),
    Join(Arrival<S>, OwnedSemaphorePermit),
    Lead {
        flight: Flight<S, C>,
        arrival: Arrival<S>,
        stale: Option<Arc<S::Set>>,
    },
}

/// The last fetched key set and the fetch that replaces it. Cloning shares both.
pub(crate) struct KeyFlights<S: FetchSet, C> {
    shared: Arc<Shared<S, C>>,
}

impl<S: FetchSet, C> KeyFlights<S, C> {
    pub(crate) fn source(&self) -> &S {
        &self.shared.source
    }

    pub(crate) fn clock(&self) -> &C {
        &self.shared.clock
    }

    pub(crate) fn metric_source(&self) -> &'static str {
        self.shared.metric_source
    }

    #[cfg(test)]
    pub(crate) fn free_waiting_permits(&self) -> usize {
        self.shared.waiting.available_permits()
    }

    pub(crate) fn is_fetching(&self) -> bool {
        self.shared.state().running.is_some()
    }
}

impl<S: FetchSet, C: Clock> KeyFlights<S, C> {
    pub(crate) fn new(
        source: S,
        policy: FetchPolicy,
        metric_source: &'static str,
        clock: C,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                source,
                origin: clock.instant(),
                clock,
                policy,
                metric_source,
                waiting: Arc::new(Semaphore::new(MAX_WAITING_LOOKUPS)),
                state: Mutex::new(State {
                    snapshot: None,
                    last_attempt: None,
                    running: None,
                    overdue: None,
                    newest: 0,
                }),
            }),
        }
    }

    pub(crate) fn has_usable_set(&self) -> bool {
        let state = self.shared.state();
        self.shared.usable(&state, self.shared.now()).is_some()
    }

    /// Returns a set that has the key `key_id`.
    ///
    /// With `skip_fetch` an id that the usable set does not have is unknown at once.
    pub(crate) async fn set_with(
        &self,
        key_id: &str,
        skip_fetch: bool,
    ) -> Result<Arc<S::Set>, Miss<S::Failure>> {
        let lookup = match self.shared.look_up(key_id, skip_fetch) {
            Lookup::Fresh(set) => {
                LookupResult::Fresh.record(self.shared.metric_source);
                return Ok(set);
            }
            Lookup::Stale(set) => {
                LookupResult::Stale.record(self.shared.metric_source);
                return Ok(set);
            }
            Lookup::Miss(miss) => return Err(miss),
            waits => waits,
        };
        let stale = match &lookup {
            Lookup::Lead { stale, .. } => stale.clone(),
            _ => None,
        };
        match (self.wait_in_time(lookup, key_id).await, stale) {
            (Err(Miss::Failed { .. } | Miss::Busy { .. }), Some(stale)) => {
                LookupResult::Stale.record(self.shared.metric_source);
                Ok(stale)
            }
            (answer, _) => answer,
        }
    }

    async fn wait_in_time(
        &self,
        lookup: Lookup<S, C>,
        key_id: &str,
    ) -> Result<Arc<S::Set>, Miss<S::Failure>> {
        if let Ok(runtime) = Handle::try_current() {
            let limit = self.shared.policy.wait_limit;
            return tokio::time::timeout(limit, self.wait(lookup, key_id, &runtime))
                .await
                .unwrap_or_else(|_| Err(self.shared.busy()));
        }
        match lookup {
            Lookup::Lead {
                flight, arrival, ..
            } => {
                flight.fly().await;
                let landing = arrival.borrow().clone();
                landing.map_or_else(
                    || Err(self.shared.busy()),
                    |landing| self.shared.answer(landing, key_id),
                )
            }
            _ => Err(self.shared.busy()),
        }
    }

    /// Waits for a fetch, and for the next one when the runtime that ran it ended.
    async fn wait(
        &self,
        mut lookup: Lookup<S, C>,
        key_id: &str,
        runtime: &Handle,
    ) -> Result<Arc<S::Set>, Miss<S::Failure>> {
        loop {
            let (mut arrival, joined) = match lookup {
                Lookup::Fresh(set) | Lookup::Stale(set) => return Ok(set),
                Lookup::Miss(miss) => return Err(miss),
                Lookup::Join(arrival, permit) => (arrival, Some(permit)),
                Lookup::Lead {
                    flight,
                    arrival,
                    stale,
                } => {
                    flight.launch(runtime);
                    if let Some(stale) = stale.filter(|_| self.shared.policy.refresh_in_background)
                    {
                        LookupResult::Stale.record(self.shared.metric_source);
                        return Ok(stale);
                    }
                    (arrival, None)
                }
            };
            let landing = arrival
                .wait_for(Option::is_some)
                .await
                .map(|landing| landing.clone());
            match landing {
                Ok(Some(landing)) => return self.shared.answer(landing, key_id),
                _ if joined.is_none() => return Err(self.shared.busy()),
                _ => {}
            }
            drop(joined);
            lookup = self.shared.look_up(key_id, false);
        }
    }
}

impl<S: FetchSet, C> Shared<S, C> {
    fn state(&self) -> MutexGuard<'_, State<S>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<S: FetchSet, C: Clock> Shared<S, C> {
    fn now(&self) -> Duration {
        self.clock.instant().saturating_duration_since(self.origin)
    }

    fn usable(&self, state: &State<S>, now: Duration) -> Option<(Arc<S::Set>, bool)> {
        let snapshot = state.snapshot.as_ref()?;
        let age = now.saturating_sub(snapshot.fetched_at);
        let policy = &self.policy;
        (age < policy.fresh_for.saturating_add(policy.stale_for))
            .then(|| (Arc::clone(&snapshot.set), age < policy.fresh_for))
    }

    fn look_up(self: &Arc<Self>, key_id: &str, skip_fetch: bool) -> Lookup<S, C> {
        let mut state = self.state();
        let now = self.now();
        let usable = self.usable(&state, now);
        let has_usable_set = usable.is_some();
        let stale = match usable.filter(|(set, _)| S::has_key(set, key_id)) {
            Some((set, true)) => return Lookup::Fresh(set),
            Some((set, false)) => Some(set),
            None if has_usable_set && skip_fetch => {
                return Lookup::Miss(Miss::Unknown { fetched: false });
            }
            None => None,
        };
        self.give_up_overdue(&mut state, now);
        if let Some(running) = &mut state.running {
            return match (stale, Arc::clone(&self.waiting).try_acquire_owned()) {
                (Some(set), _) => Lookup::Stale(set),
                (None, Ok(permit)) => Lookup::Join(running.arrival.clone(), permit),
                (None, Err(_)) => Lookup::Miss(self.refuse(running, now)),
            };
        }
        let wants_new_id = has_usable_set && stale.is_none();
        if let Some(refusal) = self.cooling_down(&state, now, wants_new_id) {
            return stale.map_or(Lookup::Miss(refusal), Lookup::Stale);
        }
        let (landing, arrival) = watch::channel(None);
        state.newest = state.newest.wrapping_add(1);
        state.running = Some(Running {
            started: now,
            arrival: arrival.clone(),
            task: None,
            refused: false,
        });
        Lookup::Lead {
            flight: Flight {
                shared: Arc::clone(self),
                number: state.newest,
                started: now,
                starts_cooldown: self.policy.known_ids_start_cooldown || wants_new_id,
                key_id: key_id.to_owned(),
                replaces: state.overdue.take(),
                detached: false,
                landing,
                landed: None,
            },
            arrival,
            stale,
        }
    }

    /// Counts a fetch past its limit as one that failed when it started, so the
    /// next one starts at most once per cooldown.
    fn give_up_overdue(&self, state: &mut State<S>, now: Duration) {
        let overdue = state
            .running
            .take_if(|running| now.saturating_sub(running.started) >= self.policy.wait_limit);
        if let Some(running) = overdue {
            self.log_overdue();
            state.overdue = running.task;
            state.last_attempt = Some(Attempt {
                at: running.started,
                outcome: Outcome::Failed(None),
            });
        }
    }

    /// Why no fetch may start now. Unless known key ids start the cooldown too,
    /// a good fetch blocks only key ids that the usable set does not have.
    fn cooling_down(
        &self,
        state: &State<S>,
        now: Duration,
        wants_new_id: bool,
    ) -> Option<Miss<S::Failure>> {
        let last = state.last_attempt.as_ref()?;
        if jwks_refresh_allowed(Some(last.at), now, self.policy.cooldown) {
            return None;
        }
        match &last.outcome {
            Outcome::Fetched if wants_new_id => Some(Miss::Unknown { fetched: false }),
            Outcome::Fetched => self.policy.known_ids_start_cooldown.then(|| Miss::Failed {
                failure: None,
                retry_after: self.cooldown_left(last.at, now),
            }),
            Outcome::Failed(failure) => Some(Miss::Failed {
                failure: failure.clone(),
                retry_after: self.cooldown_left(last.at, now),
            }),
        }
    }

    fn cooldown_left(&self, since: Duration, now: Duration) -> Duration {
        since
            .saturating_add(self.policy.cooldown)
            .saturating_sub(now)
    }

    fn log_overdue(&self) {
        tracing::warn!(
            source = self.metric_source,
            "signing-key fetch ran past its limit"
        );
    }

    /// Turns a lookup away from the running fetch. Only the first one per fetch is logged.
    fn refuse(&self, running: &mut Running<S>, now: Duration) -> Miss<S::Failure> {
        if !std::mem::replace(&mut running.refused, true) {
            tracing::warn!(
                source = self.metric_source,
                "signing-key fetch is slow, lookups that need it fail"
            );
        }
        let ends = running.started.saturating_add(self.policy.wait_limit);
        Miss::Busy {
            retry_after: ends.saturating_sub(now),
        }
    }

    fn busy(&self) -> Miss<S::Failure> {
        let mut state = self.state();
        match &mut state.running {
            Some(running) => self.refuse(running, self.now()),
            None => Miss::Busy {
                retry_after: Duration::ZERO,
            },
        }
    }

    fn answer(&self, landing: Landing<S>, key_id: &str) -> Result<Arc<S::Set>, Miss<S::Failure>> {
        match landing.0 {
            Ok(set) if S::has_key(&set, key_id) => Ok(set),
            Ok(_) => Err(Miss::Unknown { fetched: true }),
            Err(failure) => Err(Miss::Failed {
                failure,
                retry_after: self.policy.cooldown,
            }),
        }
    }
}

/// The one running fetch. Dropping it ends the flight on every path: a new set,
/// a failure, a panic, or a cancelled task.
struct Flight<S: FetchSet, C: Clock> {
    shared: Arc<Shared<S, C>>,
    number: u64,
    started: Duration,
    starts_cooldown: bool,
    key_id: String,
    replaces: Option<AbortHandle>,
    detached: bool,
    landing: watch::Sender<Option<Landing<S>>>,
    landed: Option<Result<S::Set, S::Failure>>,
}

impl<S: FetchSet, C: Clock> Flight<S, C> {
    fn launch(mut self, runtime: &Handle) {
        self.detached = true;
        if let Some(overdue) = self.replaces.take() {
            overdue.abort();
        }
        let shared = Arc::clone(&self.shared);
        let number = self.number;
        let task = runtime.spawn(self.fly().in_current_span()).abort_handle();
        let mut state = shared.state();
        if state.newest == number
            && let Some(running) = &mut state.running
        {
            running.task = Some(task);
        }
    }

    async fn fly(mut self) {
        let shared = Arc::clone(&self.shared);
        self.landed = Some(shared.source.fetch().await);
    }
}

impl<S: FetchSet, C: Clock> Drop for Flight<S, C> {
    fn drop(&mut self) {
        let shared = Arc::clone(&self.shared);
        let landed = self.landed.take();
        let mut state = shared.state();
        if state.newest != self.number {
            return;
        }
        let ended = shared.now();
        let overdue = ended.saturating_sub(self.started) >= shared.policy.wait_limit;
        if state.running.take().is_some() && overdue {
            shared.log_overdue();
        }
        if landed.is_none() {
            tracing::warn!(
                source = shared.metric_source,
                "signing-key fetch ended without an answer"
            );
        }
        let landing = match landed {
            None if self.detached && !std::thread::panicking() => return,
            Some(Ok(set)) => {
                LookupResult::Fetched.record(shared.metric_source);
                if self.starts_cooldown || !S::has_key(&set, &self.key_id) {
                    state.last_attempt = Some(Attempt {
                        at: ended,
                        outcome: Outcome::Fetched,
                    });
                } else {
                    state
                        .last_attempt
                        .take_if(|last| matches!(last.outcome, Outcome::Failed(_)));
                }
                let set = Arc::new(set);
                state.snapshot = Some(Snapshot {
                    set: Arc::clone(&set),
                    fetched_at: if overdue { self.started } else { ended },
                });
                Landing(Ok(set))
            }
            failed => {
                LookupResult::Failed.record(shared.metric_source);
                let failure = failed.and_then(Result::err);
                state.last_attempt = Some(Attempt {
                    at: ended,
                    outcome: Outcome::Failed(failure.clone()),
                });
                Landing(Err(failure))
            }
        };
        self.landing.send_replace(Some(landing));
    }
}
