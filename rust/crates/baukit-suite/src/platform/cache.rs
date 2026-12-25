use super::*;
use baukit_resilience::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, RwLock};

const FREE_TIER: &str = "free";
/// The `valid_until` of a contested row, before every clock.
pub(crate) const CONTESTED_VALID_UNTIL: i64 = -1;
/// How often a read asks the hub while other answers keep meeting its own in the cache. Then it
/// returns the last answer without a row for it.
const PULL_ATTEMPTS: usize = 3;
pub const FREE_CACHE_TTL_SECONDS: i64 = 60;
/// After a failed hub pull, reads skip the hub for this long and serve a
/// snapshot in its grace window, or fail with this `Retry-After`.
pub const ENTITLEMENT_FAILURE_COOLDOWN: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntitlementSnapshot {
    pub subject: String,
    pub product_id: String,
    pub tier: String,
    pub features: Vec<String>,
    pub revision: u64,
    /// Exclusive Unix-second deadline. Pull adapters choose their refresh interval.
    pub valid_until: i64,
    pub grace_until: Option<i64>,
}
impl From<TicketClaims> for EntitlementSnapshot {
    fn from(claims: TicketClaims) -> Self {
        Self {
            subject: claims.sub,
            product_id: claims.aud,
            tier: claims.tier,
            features: claims.features,
            revision: claims.rev,
            valid_until: claims.exp,
            grace_until: claims.grace,
        }
    }
}
impl EntitlementSnapshot {
    pub(crate) fn validate(&self) -> Result<(), PlatformError> {
        if self.subject.is_empty()
            || self.product_id.is_empty()
            || self.tier.is_empty()
            || self.revision > MAX_TICKET_REVISION
            || self.valid_until < 0
        {
            return Err(PlatformError::Invalid);
        }
        Ok(())
    }
    /// A free snapshot that no read serves. It only holds `revision`.
    pub(crate) fn expired_at(subject: &str, product_id: &str, revision: u64) -> Self {
        Self {
            subject: subject.into(),
            product_id: product_id.into(),
            tier: FREE_TIER.into(),
            features: Vec::new(),
            revision,
            valid_until: 0,
            grace_until: None,
        }
    }
    pub(crate) fn is_free(&self) -> bool {
        self.tier == FREE_TIER && self.features.is_empty()
    }
    /// The free snapshot for a hub without entitlements for the subject, when the cache held
    /// `seen` before the hub was asked. It outranks a paid `seen` and keeps the revision of a free
    /// one. The hub does not count these answers, so its own revision can be lower.
    pub(crate) fn no_entitlements(
        subject: &str,
        product_id: &str,
        seen: Option<&Self>,
        now: i64,
    ) -> Self {
        Self {
            subject: subject.into(),
            product_id: product_id.into(),
            tier: FREE_TIER.into(),
            features: Vec::new(),
            revision: seen.map_or(0, |seen| {
                if seen.is_free() {
                    seen.revision
                } else {
                    seen.revision.saturating_add(1)
                }
            }),
            valid_until: now.saturating_add(FREE_CACHE_TTL_SECONDS),
            grace_until: None,
        }
    }
    /// Whether the row says that two answers met and nobody knows which one is newer.
    fn is_contested(&self) -> bool {
        self.valid_until < 0
    }
}
/// Names one write of a row. Versions are equal or not, and have no order.
///
/// A version is only valid during one hub call, so never store it. When a restore or another
/// maintenance step gives a row a new version, a held answer meets a changed row, and the next read
/// asks the hub again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RowVersion(String);
impl RowVersion {
    /// The version with the name `token`. Every write of a row needs a token of its own, also when
    /// the new snapshot equals the old one and when the row was deleted before. The content of the
    /// row is no such token.
    pub fn from_token(token: impl Into<String>) -> Self {
        Self(token.into())
    }
    /// The token, to bind it in the statement that compares and writes.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.0
    }
}
/// A stored snapshot and the version of its row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredEntitlement {
    pub snapshot: EntitlementSnapshot,
    pub version: RowVersion,
}
impl StoredEntitlement {
    /// The snapshot after `answer`, a write of `origin`, met this row. `None` leaves the row as it
    /// is.
    fn merged(
        &self,
        answer: &EntitlementSnapshot,
        origin: Origin<'_>,
    ) -> Option<EntitlementSnapshot> {
        let row = &self.snapshot;
        let unchanged = origin == Origin::Pull(Some(&self.version));
        if unchanged && row.is_free() {
            return Some(answer.clone());
        }
        let newer = row.revision < answer.revision
            || row.revision == answer.revision && row.valid_until < answer.valid_until;
        let comparable = unchanged || origin == Origin::Direct || row.is_free() == answer.is_free();
        if newer && comparable {
            return Some(answer.clone());
        }
        let contested =
            !unchanged && origin != Origin::Direct && (row.is_free() || answer.is_free());
        contested.then(|| EntitlementSnapshot {
            tier: FREE_TIER.into(),
            features: Vec::new(),
            revision: row.revision.max(answer.revision),
            valid_until: CONTESTED_VALID_UNTIL,
            grace_until: None,
            ..row.clone()
        })
    }
}
/// What a cache knows about the snapshot it writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Origin<'a> {
    /// The caller vouches for the order, so only the revision and `valid_until` count.
    Direct,
    /// The answer to a pull that began when the row had this version, `None` without a row.
    Pull(Option<&'a RowVersion>),
}
impl<'a> Origin<'a> {
    pub(crate) fn pull(seen: Option<&'a StoredEntitlement>) -> Self {
        Self::Pull(seen.map(|seen| &seen.version))
    }
}
pub trait EntitlementCache: Send + Sync + 'static {
    /// Keep revision cursors even when a snapshot expires. Reads never return
    /// an expired snapshot. Storage failures must remain errors.
    fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> impl Future<Output = Result<Option<EntitlementSnapshot>, PlatformError>> + Send;
    /// The stored snapshot even after `valid_until`, so reads can serve it
    /// until `grace_until` while the source fails.
    fn retained(
        &self,
        subject: &str,
        product_id: &str,
    ) -> impl Future<Output = Result<Option<EntitlementSnapshot>, PlatformError>> + Send {
        async move {
            let stored = self.stored(subject, product_id).await?;
            Ok(stored.map(|stored| stored.snapshot))
        }
    }
    /// [`Self::retained`] with the version of the row, for [`Self::store_after`]. Read both in one
    /// step, and never in the transaction that stores the answer.
    fn stored(
        &self,
        subject: &str,
        product_id: &str,
    ) -> impl Future<Output = Result<Option<StoredEntitlement>, PlatformError>> + Send;
    /// The retained revision cursor, including expired snapshots.
    fn revision(
        &self,
        subject: &str,
        product_id: &str,
    ) -> impl Future<Output = Result<u64, PlatformError>> + Send;
    /// Serve and store nothing older than `revision`. A snapshot below it becomes an expired free
    /// one at `revision`, also when there is none, so [`Self::store`] ignores an older answer that
    /// arrives late. A snapshot at or above `revision` stays.
    fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send;
    /// Remove every product snapshot and revision cursor for this subject, for an erasure.
    /// After a change use [`Self::require_revision`]. Without the cursor an older answer that
    /// arrives late is stored again. A late event or read can also create the row again, unless the
    /// cache checks the erasure, as `PostgresEntitlementCache::with_erasure_fence` does.
    fn forget(&self, subject: &str) -> impl Future<Output = Result<(), PlatformError>> + Send;
    /// Ignore older revisions and shorter-lived repeats of the same revision. An adapter may
    /// store nothing for a subject without a row, so do not read the row back.
    fn store(
        &self,
        snapshot: &EntitlementSnapshot,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send;
    /// A PostgreSQL adapter uses the receipt transaction when available. Other
    /// adapters must make repeated writes safe after receipt failure.
    fn store_in_context(
        &self,
        snapshot: &EntitlementSnapshot,
        _context: &mut EventContext<'_>,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send {
        async move { self.store(snapshot).await }
    }
    /// Store the answer to a pull that began when the cache held `seen`, the result of
    /// [`Self::stored`]. A snapshot is free when its tier is `free` and it has no features.
    ///
    /// Only the version says whether the cache still holds `seen`. A row can look the same again
    /// after other answers.
    ///
    /// - While the cache still holds `seen` and `seen` is free, the answer replaces it at any
    ///   revision. The revision of a free snapshot can be higher than the hub's.
    /// - When another row was stored since, the revision decides between two paid snapshots, and a
    ///   free answer that is newer by the rule of [`Self::store`] replaces a free row.
    /// - Any other answer that meets another row leaves a contested row: free, without features,
    ///   at the higher of the two revisions, with a negative `valid_until`. Free answers
    ///   have no revision of their own, so nobody knows which one is newer, and the next read asks
    ///   the hub again.
    /// - While the cache still holds a paid `seen`, the rule of [`Self::store`] applies.
    ///
    /// Compare and write in one step. The default calls [`Self::store`]. An account that buys
    /// after free answers can then stay without its plan until the hub's revision catches up, and
    /// an ended plan can stay until its ticket expires.
    fn store_after(
        &self,
        _seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send {
        async move { self.store(snapshot).await }
    }
    /// [`Self::store_after`] with the transaction rule of [`Self::store_in_context`].
    fn store_after_in_context(
        &self,
        _seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
        context: &mut EventContext<'_>,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send {
        async move { self.store_in_context(snapshot, context).await }
    }
}

#[derive(Default)]
pub struct InMemoryEntitlementCache {
    entries: RwLock<Entries>,
}
#[derive(Default)]
struct Entries {
    rows: BTreeMap<(String, String), StoredEntitlement>,
    writes: u64,
}
impl InMemoryEntitlementCache {
    async fn write(
        &self,
        snapshot: &EntitlementSnapshot,
        origin: Origin<'_>,
    ) -> Result<(), PlatformError> {
        snapshot.validate()?;
        let mut entries = self.entries.write().await;
        let key = (snapshot.subject.clone(), snapshot.product_id.clone());
        let row = match entries.rows.get(&key) {
            Some(stored) => stored.merged(snapshot, origin),
            None => Some(snapshot.clone()),
        };
        if let Some(snapshot) = row {
            entries.writes += 1;
            let version = RowVersion::from_token(entries.writes.to_string());
            entries
                .rows
                .insert(key, StoredEntitlement { snapshot, version });
        }
        Ok(())
    }
}
impl EntitlementCache for InMemoryEntitlementCache {
    async fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        Ok(self
            .entries
            .read()
            .await
            .rows
            .get(&(subject.into(), product_id.into()))
            .map(|row| &row.snapshot)
            .filter(|snapshot| now < snapshot.valid_until)
            .cloned())
    }
    async fn stored(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<StoredEntitlement>, PlatformError> {
        Ok(self
            .entries
            .read()
            .await
            .rows
            .get(&(subject.into(), product_id.into()))
            .cloned())
    }
    async fn revision(&self, subject: &str, product_id: &str) -> Result<u64, PlatformError> {
        Ok(self
            .entries
            .read()
            .await
            .rows
            .get(&(subject.into(), product_id.into()))
            .map_or(0, |row| row.snapshot.revision))
    }
    async fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> Result<(), PlatformError> {
        self.store(&EntitlementSnapshot::expired_at(
            subject, product_id, revision,
        ))
        .await
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        self.entries
            .write()
            .await
            .rows
            .retain(|(entry_subject, _), _| entry_subject != subject);
        Ok(())
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        self.write(snapshot, Origin::Direct).await
    }
    async fn store_after(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
    ) -> Result<(), PlatformError> {
        self.write(snapshot, Origin::pull(seen)).await
    }
    async fn store_after_in_context(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.store_after(seen, snapshot).await
    }
}
#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct StandaloneEntitlements {
    pub tier: String,
    pub features: Vec<String>,
}
impl Default for StandaloneEntitlements {
    fn default() -> Self {
        Self {
            tier: "free".into(),
            features: Vec::new(),
        }
    }
}
/// A snapshot and whether it is past `valid_until`, served within its grace
/// window because the hub failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntitlementRead {
    pub snapshot: EntitlementSnapshot,
    pub stale: bool,
}

/// Why [`Entitlements`] returned no snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EntitlementError {
    /// The hub failed and no snapshot is within its grace window. Answer
    /// `503` with this `Retry-After`; `From<EntitlementError> for ApiError` does.
    #[error("entitlements_unavailable")]
    Unavailable { retry_after: Duration },
    /// The entitlement cache failed.
    #[error(transparent)]
    Platform(#[from] PlatformError),
}
impl From<EntitlementError> for baukit_http::ApiError {
    fn from(error: EntitlementError) -> Self {
        match error {
            EntitlementError::Unavailable { retry_after } => Self::unavailable(retry_after),
            EntitlementError::Platform(PlatformError::Unavailable) => {
                Self::unavailable(ENTITLEMENT_FAILURE_COOLDOWN)
            }
            EntitlementError::Platform(error) => Self::internal(error),
        }
    }
}

/// The same read API serves hub and standalone products. Tier meanings remain
/// product policy; this crate only compares tier and feature keys exactly.
pub struct Entitlements<C = NoEntitlementBackend, S = NoEntitlementBackend, K = SystemClock> {
    product_id: String,
    mode: EntitlementMode<C, S, K>,
}
impl<C, S, K> Clone for Entitlements<C, S, K> {
    fn clone(&self) -> Self {
        Self {
            product_id: self.product_id.clone(),
            mode: match &self.mode {
                EntitlementMode::Hub(hub) => EntitlementMode::Hub(Arc::clone(hub)),
                EntitlementMode::Standalone(default) => {
                    EntitlementMode::Standalone(default.clone())
                }
            },
        }
    }
}
enum EntitlementMode<C, S, K> {
    Hub(Arc<HubEntitlements<C, S, K>>),
    Standalone(StandaloneEntitlements),
}
struct HubEntitlements<C, S, K> {
    cache: Arc<C>,
    source: Arc<S>,
    flights: Mutex<BTreeMap<String, Weak<Mutex<()>>>>,
    clock: Arc<K>,
    cooldown: std::sync::Mutex<Option<Instant>>,
}
/// The cache and source of standalone [`Entitlements`], which never reads either.
pub enum NoEntitlementBackend {}
impl EntitlementCache for NoEntitlementBackend {
    async fn get(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        match *self {}
    }
    async fn stored(&self, _: &str, _: &str) -> Result<Option<StoredEntitlement>, PlatformError> {
        match *self {}
    }
    async fn revision(&self, _: &str, _: &str) -> Result<u64, PlatformError> {
        match *self {}
    }
    async fn require_revision(&self, _: &str, _: &str, _: u64) -> Result<(), PlatformError> {
        match *self {}
    }
    async fn forget(&self, _: &str) -> Result<(), PlatformError> {
        match *self {}
    }
    async fn store(&self, _: &EntitlementSnapshot) -> Result<(), PlatformError> {
        match *self {}
    }
}
impl EntitlementSource for NoEntitlementBackend {
    async fn pull(&self, _: &str, _: &str) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        match *self {}
    }
}
impl Entitlements {
    pub fn standalone(product_id: String, default: StandaloneEntitlements) -> Self {
        Self::standalone_with(product_id, default)
    }
}
impl<C: EntitlementCache, S: EntitlementSource> Entitlements<C, S> {
    pub fn hub(product_id: String, cache: Arc<C>, source: Arc<S>) -> Self {
        Self::hub_with_clock(product_id, cache, source, Arc::new(SystemClock))
    }
}
impl<C: EntitlementCache, S: EntitlementSource, K: Clock> Entitlements<C, S, K> {
    /// [`Self::hub`] with the clock that drives the failure cooldown.
    pub fn hub_with_clock(
        product_id: String,
        cache: Arc<C>,
        source: Arc<S>,
        clock: Arc<K>,
    ) -> Self {
        Self {
            product_id,
            mode: EntitlementMode::Hub(Arc::new(HubEntitlements {
                cache,
                source,
                flights: Mutex::default(),
                clock,
                cooldown: std::sync::Mutex::new(None),
            })),
        }
    }
    pub(crate) fn standalone_with(product_id: String, default: StandaloneEntitlements) -> Self {
        Self {
            product_id,
            mode: EntitlementMode::Standalone(default),
        }
    }
    /// The current snapshot. While the hub fails, a snapshot past `valid_until`
    /// but before `grace_until` is returned with `stale: true`.
    ///
    /// # Errors
    ///
    /// `EntitlementError::Unavailable` in hub mode when the pull fails or is cooling down after a
    /// failure, and no snapshot is within its grace window. A pull fails when the source fails
    /// with anything but `NoEntitlements`, or returns a snapshot that is invalid, already expired,
    /// for another subject or product, or older than the cached revision of a paid plan. `retry_after` is the
    /// source's own delay (an open breaker) or the remaining [`ENTITLEMENT_FAILURE_COOLDOWN`].
    /// `Platform` for cache read and write errors and when the snapshot is gone after the store.
    /// Standalone mode never fails.
    pub async fn read(&self, subject: &str, now: i64) -> Result<EntitlementRead, EntitlementError> {
        match &self.mode {
            EntitlementMode::Hub(hub) => hub.read(subject, &self.product_id, now).await,
            EntitlementMode::Standalone(default) => Ok(EntitlementRead {
                snapshot: EntitlementSnapshot {
                    subject: subject.into(),
                    product_id: self.product_id.clone(),
                    tier: default.tier.clone(),
                    features: default.features.clone(),
                    revision: 0,
                    valid_until: i64::MAX,
                    grace_until: None,
                },
                stale: false,
            }),
        }
    }
    /// [`Self::read`] without the staleness flag.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::read`].
    pub async fn current(
        &self,
        subject: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, EntitlementError> {
        Ok(Some(self.read(subject, now).await?.snapshot))
    }
    /// # Errors
    ///
    /// The errors of [`Self::read`].
    pub async fn has_entitlement(
        &self,
        subject: &str,
        feature: &str,
        now: i64,
    ) -> Result<bool, EntitlementError> {
        Ok(self
            .current(subject, now)
            .await?
            .is_some_and(|s| s.features.iter().any(|f| f == feature)))
    }
    /// # Errors
    ///
    /// The errors of [`Self::read`].
    pub async fn has_tier(
        &self,
        subject: &str,
        tier: &str,
        now: i64,
    ) -> Result<bool, EntitlementError> {
        Ok(self
            .current(subject, now)
            .await?
            .is_some_and(|s| s.tier == tier))
    }
}
impl<C: EntitlementCache, S: EntitlementSource, K: Clock> HubEntitlements<C, S, K> {
    async fn read(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<EntitlementRead, EntitlementError> {
        if let Some(read) = self.fresh(subject, product_id, now).await? {
            return Ok(read);
        }
        if let Some(retry_after) = self.cooling_down() {
            return self.grace(subject, product_id, now, retry_after).await;
        }
        let flight = self.flight(subject).await;
        let _guard = flight.lock().await;
        if let Some(read) = self.fresh(subject, product_id, now).await? {
            return Ok(read);
        }
        if let Some(retry_after) = self.cooling_down() {
            return self.grace(subject, product_id, now, retry_after).await;
        }
        let started = self.clock.instant();
        for attempt in 1..=PULL_ATTEMPTS {
            let waited = self.clock.instant().saturating_duration_since(started);
            let now = now.saturating_add(i64::try_from(waited.as_secs()).unwrap_or(i64::MAX));
            let seen = self.cache.stored(subject, product_id).await?;
            let pulled = pull_checked(
                self.source.as_ref(),
                subject,
                product_id,
                seen.as_ref().map(|seen| &seen.snapshot),
                0,
                now,
            );
            let snapshot = match pulled.await.and_then(|snapshot| unexpired(snapshot, now)) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let retry_after = self.failed(error);
                    return self.grace(subject, product_id, now, retry_after).await;
                }
            };
            self.cache.store_after(seen.as_ref(), &snapshot).await?;
            // A concurrent event may have stored a newer revision during the pull.
            if let Some(read) = self.fresh(subject, product_id, now).await? {
                return Ok(read);
            }
            match self.cache.retained(subject, product_id).await? {
                Some(stored) if stored.is_contested() && attempt < PULL_ATTEMPTS => {}
                Some(stored) if !stored.is_contested() && stored.revision > snapshot.revision => {
                    break;
                }
                _ => {
                    return Ok(EntitlementRead {
                        snapshot,
                        stale: false,
                    });
                }
            }
        }
        Err(EntitlementError::Platform(PlatformError::Unavailable))
    }
    async fn fresh(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementRead>, PlatformError> {
        Ok(self
            .cache
            .get(subject, product_id, now)
            .await?
            .map(|snapshot| EntitlementRead {
                snapshot,
                stale: false,
            }))
    }
    async fn grace(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
        retry_after: Duration,
    ) -> Result<EntitlementRead, EntitlementError> {
        self.cache
            .retained(subject, product_id)
            .await?
            .filter(|snapshot| snapshot.grace_until.is_some_and(|grace| now < grace))
            .map(|snapshot| EntitlementRead {
                snapshot,
                stale: true,
            })
            .ok_or(EntitlementError::Unavailable { retry_after })
    }
    async fn flight(&self, subject: &str) -> Arc<Mutex<()>> {
        let mut flights = self.flights.lock().await;
        flights.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = flights.get(subject).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(Mutex::new(()));
        flights.insert(subject.into(), Arc::downgrade(&lock));
        lock
    }
    fn cooling_down(&self) -> Option<Duration> {
        let until = (*self.lock_cooldown())?;
        until
            .checked_duration_since(self.clock.instant())
            .filter(|remaining| !remaining.is_zero())
    }
    /// Starts the cooldown when the hub itself failed and returns the delay
    /// callers should wait.
    fn failed(&self, error: EntitlementSourceError) -> Duration {
        let retry_after = match error {
            EntitlementSourceError::CoolingDown { retry_after } => retry_after,
            _ => ENTITLEMENT_FAILURE_COOLDOWN,
        };
        if matches!(
            error,
            EntitlementSourceError::Unavailable | EntitlementSourceError::CoolingDown { .. }
        ) {
            *self.lock_cooldown() = self.clock.instant().checked_add(retry_after);
        }
        retry_after
    }
    fn lock_cooldown(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.cooldown.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
fn unexpired(
    snapshot: EntitlementSnapshot,
    now: i64,
) -> Result<EntitlementSnapshot, EntitlementSourceError> {
    if snapshot.valid_until <= now {
        return Err(EntitlementSourceError::Invalid);
    }
    Ok(snapshot)
}
pub trait EntitlementSource: Send + Sync + 'static {
    /// Pull current state with the product's service credentials, or obtain and
    /// verify a ticket. Bind both subject and product before returning it.
    fn pull(
        &self,
        subject: &str,
        product_id: &str,
    ) -> impl Future<Output = Result<EntitlementSnapshot, EntitlementSourceError>> + Send;
}

/// Only these two hub responses mean no entitlements. Other HTTP failures
/// remain errors, including product availability and service authorization errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EntitlementSourceError {
    #[error("no_entitlements")]
    NoEntitlements,
    #[error("entitlement_source_unavailable")]
    Unavailable,
    /// The source refused to call the hub, for example while its breaker is
    /// open. Retry after `retry_after`.
    #[error("entitlement_source_unavailable")]
    CoolingDown { retry_after: std::time::Duration },
    #[error("entitlement_source_invalid")]
    Invalid,
}
impl EntitlementSourceError {
    pub fn from_hub_response(status: u16, code: &str) -> Self {
        match (status, code) {
            (404, "platform_subject_not_found") | (403, "account_inactive") => Self::NoEntitlements,
            _ => Self::Unavailable,
        }
    }
}
impl From<EntitlementSourceError> for PlatformError {
    fn from(_: EntitlementSourceError) -> Self {
        // A bad pull must not permanently reject an otherwise valid notification.
        Self::Unavailable
    }
}
/// Pulls when the cache holds `seen`. The answer has to reach `announced`, the revision of the
/// event, and the revision of a paid `seen`.
async fn pull_checked(
    source: &impl EntitlementSource,
    subject: &str,
    product_id: &str,
    seen: Option<&EntitlementSnapshot>,
    announced: u64,
    now: i64,
) -> Result<EntitlementSnapshot, EntitlementSourceError> {
    let snapshot = match source.pull(subject, product_id).await {
        Ok(snapshot) => snapshot,
        Err(EntitlementSourceError::NoEntitlements) => {
            let mut free = EntitlementSnapshot::no_entitlements(subject, product_id, seen, now);
            free.revision = free.revision.max(announced);
            free
        }
        Err(error) => return Err(error),
    };
    let lowest = seen
        .filter(|seen| !seen.is_free())
        .map_or(announced, |paid| paid.revision.max(announced));
    snapshot
        .validate()
        .map_err(|_| EntitlementSourceError::Invalid)?;
    if snapshot.subject != subject
        || snapshot.product_id != product_id
        || snapshot.revision < lowest
    {
        return Err(EntitlementSourceError::Invalid);
    }
    Ok(snapshot)
}

/// Pulls before the receipt transaction; applies the revision-checked snapshot
/// inside it. Pull failure leaves the receipt uncommitted for a hub retry.
pub struct EntitlementEventHandler<C, S, N> {
    product_id: String,
    cache: Arc<C>,
    source: Arc<S>,
    next: Arc<N>,
}
impl<C: EntitlementCache, S: EntitlementSource, N: PlatformEventHandler>
    EntitlementEventHandler<C, S, N>
{
    pub fn new(product_id: String, cache: Arc<C>, source: Arc<S>, next: Arc<N>) -> Self {
        Self {
            product_id,
            cache,
            source,
            next,
        }
    }
}
/// The snapshot [`EntitlementEventHandler`] pulled, applied in the receipt transaction.
pub struct PreparedEntitlements<C> {
    cache: Arc<C>,
    seen: Option<StoredEntitlement>,
    snapshot: EntitlementSnapshot,
}
impl<C: EntitlementCache> PlatformEventHandler for PreparedEntitlements<C> {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        _: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.cache
            .store_after_in_context(self.seen.as_ref(), &self.snapshot, context)
            .await
    }
}
impl<C, S, N> EntitlementEventHandler<C, S, N> {
    fn reject_another_product(&self, event: &PlatformEvent) -> Result<(), PlatformError> {
        let product = match event.kind() {
            PlatformEventKind::EntitlementsChanged(changed) => &changed.product,
            PlatformEventKind::SeatChanged(changed) => &changed.product,
            _ => return Ok(()),
        };
        if *product == self.product_id {
            Ok(())
        } else {
            Err(PlatformError::Invalid)
        }
    }
}
impl<C: EntitlementCache, S: EntitlementSource, N: PlatformEventHandler> PlatformEventHandler
    for EntitlementEventHandler<C, S, N>
{
    type Prepared = ChainedPrepared<PreparedEntitlements<C>, N::Prepared>;
    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.prepare_at(event, SystemClock.now()).await
    }
    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.reject_another_product(event)?;
        if let PlatformEventKind::EntitlementsChanged(changed) = event.kind() {
            let seen = self
                .cache
                .stored(&changed.suite_subject, &self.product_id)
                .await?;
            let snapshot = pull_checked(
                self.source.as_ref(),
                &changed.suite_subject,
                &self.product_id,
                seen.as_ref().map(|seen| &seen.snapshot),
                changed.revision,
                now.as_second(),
            )
            .await?;
            return Ok(Some(ChainedPrepared::Own(PreparedEntitlements {
                cache: Arc::clone(&self.cache),
                seen,
                snapshot,
            })));
        }
        Ok(self
            .next
            .prepare_at(event, now)
            .await?
            .map(ChainedPrepared::Next))
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.reject_another_product(event)?;
        if matches!(event.kind(), PlatformEventKind::EntitlementsChanged(_)) {
            // A custom inbox that skipped preparation must leave the event retryable.
            return Err(PlatformError::Unavailable);
        }
        self.next.handle(event, context).await
    }
}
