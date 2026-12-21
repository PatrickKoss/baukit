//! A signing-key cache that keeps verifying known key ids while the key source is down.
//!
//! [`KeySetCache`] caches the sets of a [`KeySource`] under a [`StalePolicy`]:
//!
//! - Within `fresh_for` a known key id is served without a fetch.
//! - Within `stale_for` after that, a known key id is still served while one
//!   background task refreshes the set, so no lookup waits for the fetch.
//! - An unknown key id waits for the running fetch or starts one, at most once
//!   per `failure_cooldown`, and never verifies against a stale set.
//! - A fetch runs in its own task on the tokio runtime of the lookup that started
//!   it, which needs a timer. A lookup that is dropped does not stop it.
//! - At most 256 lookups wait, for at most 15 seconds. A slower fetch counts as
//!   failed, and a later lookup replaces it.
//! - Every fetch counts as `fetched` or `failed` in
//!   `auth_key_cache_requests_total{source, result}`, and every lookup that a
//!   cached set answers as `fresh` or `stale`.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use aws_lc_rs::digest;
use baukit_resilience::{Clock, StalePolicy, SystemClock};

use crate::key_flight::{FetchPolicy, FetchSet, KeyFlights, LookupResult, Miss};

const UNKNOWN_KEY_TTL: Duration = Duration::from_secs(30);
const MAX_UNKNOWN_KEYS: usize = 128;
/// Half of the default request timeout of baukit-http, so a waiting request can
/// still answer, and more than the 10 seconds an egress request takes at most by
/// default, name lookup included.
const FETCH_WAIT_LIMIT: Duration = Duration::from_secs(15);

/// A fetched key set that can look up a key by its id.
pub trait KeySet: Send + Sync + 'static {
    /// The key type handed to the verifier.
    type Key: Clone;

    /// Returns the key with id `key_id`.
    fn key(&self, key_id: &str) -> Option<&Self::Key>;
}

impl<K: Clone + Send + Sync + 'static> KeySet for BTreeMap<String, K> {
    type Key = K;

    fn key(&self, key_id: &str) -> Option<&K> {
        self.get(key_id)
    }
}

/// Port that fetches the current key set, for example over HTTP.
pub trait KeySource: Send + Sync + 'static {
    /// The fetched set.
    type Set: KeySet;
    /// Why a fetch failed.
    type Error: Send + 'static;

    /// Fetches the current key set.
    fn fetch(&self) -> impl Future<Output = Result<Self::Set, Self::Error>> + Send;
}

/// Why [`KeySetCache::key_for`] returned no key.
#[derive(Debug)]
pub enum KeyLookupError<E> {
    /// No current key set has the id. Also returned during a cooldown, which
    /// keeps unknown ids from hammering the source.
    UnknownKeyId,
    /// The fetch failed and no usable set is cached. One lookup per fetch gets the
    /// error, the others get [`Self::Unavailable`].
    Fetch(E),
    /// No usable set is cached and a recent failure blocks fetching, or the
    /// running fetch has too many waiting lookups or takes too long.
    Unavailable {
        /// Time until the next fetch is allowed.
        retry_after: Duration,
    },
}

/// The key sets of a [`KeySource`], as [`KeyFlights`] shares them. The first lookup
/// that needs a failed fetch takes its error out of the cell.
struct SourceKeys<S>(S);

type SharedFailure<E> = Arc<Mutex<Option<E>>>;

impl<S: KeySource> FetchSet for SourceKeys<S> {
    type Set = S::Set;
    type Failure = SharedFailure<S::Error>;

    async fn fetch(&self) -> Result<S::Set, Self::Failure> {
        self.0
            .fetch()
            .await
            .map_err(|error| Arc::new(Mutex::new(Some(error))))
    }

    fn has_key(set: &S::Set, key_id: &str) -> bool {
        set.key(key_id).is_some()
    }
}

/// See the module docs. Cloning shares the cache.
pub struct KeySetCache<S: KeySource, C = SystemClock> {
    inner: Arc<Inner<S, C>>,
}

struct Inner<S: KeySource, C> {
    flights: KeyFlights<SourceKeys<S>, C>,
    unknown_keys: Mutex<UnknownKeys>,
}

impl<S: KeySource, C> Clone for KeySetCache<S, C> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S: KeySource, C> std::fmt::Debug for KeySetCache<S, C> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KeySetCache")
            .field("metric_source", &self.inner.flights.metric_source())
            .finish_non_exhaustive()
    }
}

impl<S: KeySource> KeySetCache<S> {
    /// An empty cache on the system clock.
    ///
    /// `metric_source` is the static `source` label, such as `oidc` or `ticket`.
    #[must_use]
    pub fn new(source: S, policy: StalePolicy, metric_source: &'static str) -> Self {
        Self::with_clock(source, policy, metric_source, SystemClock)
    }
}

impl<S: KeySource, C: Clock + Clone + 'static> KeySetCache<S, C> {
    /// An empty cache on `clock`.
    #[must_use]
    pub fn with_clock(
        source: S,
        policy: StalePolicy,
        metric_source: &'static str,
        clock: C,
    ) -> Self {
        let policy = FetchPolicy {
            fresh_for: policy.fresh_for,
            stale_for: policy.stale_for,
            cooldown: policy.failure_cooldown,
            wait_limit: FETCH_WAIT_LIMIT,
            known_ids_start_cooldown: false,
            refresh_in_background: true,
        };
        Self {
            inner: Arc::new(Inner {
                flights: KeyFlights::new(SourceKeys(source), policy, metric_source, clock),
                unknown_keys: Mutex::new(UnknownKeys::default()),
            }),
        }
    }

    /// The key source.
    #[must_use]
    pub fn source(&self) -> &S {
        &self.inner.flights.source().0
    }

    /// The clock this cache reads.
    #[must_use]
    pub fn clock(&self) -> &C {
        self.inner.flights.clock()
    }

    /// Whether a fetch is running.
    #[must_use]
    pub fn is_refreshing(&self) -> bool {
        self.inner.flights.is_fetching()
    }

    /// Returns the key with id `key_id`.
    ///
    /// # Errors
    ///
    /// [`KeyLookupError::UnknownKeyId`] when no current set has the id,
    /// [`KeyLookupError::Fetch`] or [`KeyLookupError::Unavailable`] when no
    /// usable set is cached and none could be fetched, and
    /// [`KeyLookupError::Unavailable`] when the running fetch has too many
    /// waiting lookups or takes more than 15 seconds.
    pub async fn key_for(
        &self,
        key_id: &str,
    ) -> Result<<S::Set as KeySet>::Key, KeyLookupError<S::Error>> {
        let inner = &self.inner;
        let skip_fetch = inner
            .lock_unknown()
            .contains(key_id, self.clock().instant());
        match inner.flights.set_with(key_id, skip_fetch).await {
            Ok(set) => {
                inner.lock_unknown().forget(key_id);
                set.key(key_id).cloned().ok_or(KeyLookupError::UnknownKeyId)
            }
            Err(miss) => Err(self.refusal(key_id, miss)),
        }
    }

    fn refusal(
        &self,
        key_id: &str,
        miss: Miss<SharedFailure<S::Error>>,
    ) -> KeyLookupError<S::Error> {
        let inner = &self.inner;
        let (failure, retry_after) = match miss {
            Miss::Unknown { fetched } => {
                if fetched {
                    inner
                        .lock_unknown()
                        .remember(key_id, self.clock().instant());
                }
                return KeyLookupError::UnknownKeyId;
            }
            Miss::Failed { .. } if inner.flights.has_usable_set() => {
                return KeyLookupError::UnknownKeyId;
            }
            Miss::Failed {
                failure,
                retry_after,
            } => (failure, retry_after),
            Miss::Busy { retry_after } => (None, retry_after),
        };
        let taken =
            failure.and_then(|cell| cell.lock().unwrap_or_else(PoisonError::into_inner).take());
        if let Some(error) = taken {
            return KeyLookupError::Fetch(error);
        }
        LookupResult::Failed.record(inner.flights.metric_source());
        KeyLookupError::Unavailable { retry_after }
    }
}

impl<S: KeySource, C> Inner<S, C> {
    fn lock_unknown(&self) -> MutexGuard<'_, UnknownKeys> {
        self.unknown_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Key ids recently missing from a fetched set, stored as SHA-256 digests.
#[derive(Default)]
struct UnknownKeys {
    entries: BTreeMap<[u8; 32], Instant>,
}

impl UnknownKeys {
    fn remember(&mut self, key_id: &str, now: Instant) {
        self.entries
            .retain(|_, cached_at| now.saturating_duration_since(*cached_at) < UNKNOWN_KEY_TTL);
        if self.entries.len() >= MAX_UNKNOWN_KEYS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, cached_at)| **cached_at)
                .map(|(hash, _)| *hash)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(unknown_key_hash(key_id), now);
    }

    fn contains(&self, key_id: &str, now: Instant) -> bool {
        self.entries
            .get(&unknown_key_hash(key_id))
            .is_some_and(|cached_at| now.saturating_duration_since(*cached_at) < UNKNOWN_KEY_TTL)
    }

    fn forget(&mut self, key_id: &str) {
        self.entries.remove(&unknown_key_hash(key_id));
    }
}

fn unknown_key_hash(key_id: &str) -> [u8; 32] {
    let hash = digest::digest(&digest::SHA256, key_id.as_bytes());
    let mut bytes = [0; 32];
    bytes.copy_from_slice(hash.as_ref());
    bytes
}

#[cfg(test)]
#[path = "key_set_cache_tests.rs"]
mod tests;
