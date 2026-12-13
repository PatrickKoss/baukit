//! [`KeyRingStore`] and its two ports in memory, held equal to PostgreSQL by a differential test.
//!
//! Every operation yields once before it acts, so a simulation can stop an instance between any
//! two statements. Locks and the foreign key work as in PostgreSQL: a step holds its ring, and a
//! write waits for a step that deletes its key or seals its row.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_core::clock::{Clock as _, SystemClock, Timestamp};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard},
    task::yield_now,
};

use super::{
    DeleteOutcome, KeyChange, KeyChangeLog, KeyRingStep, KeyRingStore, KeyState, ManagedKeyError,
    ManagedKeys, PassTime, ResealBatch, RingKeys, RingName, RingState, RotationRequest,
    RowWriteError, SealedRows, StoredKey,
};
use crate::EncryptedCredentials;

/// A sealed row of the in-memory table. The credentials carry the key version.
pub type MemoryRow = EncryptedCredentials;

/// A step of the `KeyRotation` model that one instance took.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryEvent {
    /// The instance, as [`MemoryKeyRingStore::for_instance`] named it.
    pub instance: String,
    /// The step.
    pub kind: MemoryEventKind,
    /// The active version afterwards.
    pub active: i32,
    /// The newest version afterwards.
    pub newest: i32,
    /// Whether a rotation is requested afterwards.
    pub requested: bool,
}

/// A step of the `KeyRotation` model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemoryEventKind {
    /// The instance read every key of the ring.
    Refresh,
    /// Someone asked for a rotation.
    RequestRotation,
    /// A prepared key exists.
    CommitPrepare(i32),
    /// The key is active.
    CommitActivate(i32),
    /// The row is sealed with the active key.
    CommitReseal(String),
    /// The key is gone, or the foreign key kept it.
    CommitDelete {
        /// Version of the key.
        version: i32,
        /// Whether the key is gone.
        deleted: bool,
    },
    /// A writer stored a row, or the foreign key refused it.
    StoreRow {
        /// Id of the row.
        row: String,
        /// Version the row names.
        version: i32,
        /// Whether the row is stored.
        stored: bool,
    },
}

#[derive(Default)]
struct Ring {
    requested: bool,
    /// Empty until the step that created the ring commits.
    root_key_since: Option<Timestamp>,
    keys: BTreeMap<i32, StoredKey>,
    rows: BTreeMap<String, MemoryRow>,
    deleting: BTreeSet<i32>,
    locked_rows: BTreeSet<String>,
    lock: Arc<AsyncMutex<()>>,
}

impl Ring {
    fn references(&self, version: i32) -> bool {
        self.rows.values().any(|row| row.key_version == version)
    }
}

#[derive(Default)]
struct State {
    rings: BTreeMap<RingName, Ring>,
    changes: Vec<KeyChange>,
    events: Vec<MemoryEvent>,
    without_foreign_key: bool,
}

impl State {
    fn event(&mut self, instance: &str, ring: &RingName, kind: MemoryEventKind) {
        let Some(found) = self.rings.get(ring) else {
            return;
        };
        let active = found
            .keys
            .values()
            .find(|key| key.state == KeyState::Active);
        self.events.push(MemoryEvent {
            instance: instance.to_owned(),
            kind,
            active: active.map_or(0, |key| key.version),
            newest: found.keys.keys().next_back().copied().unwrap_or(0),
            requested: found.requested,
        });
    }
}

/// [`KeyRingStore`] in memory. Clones share the tables.
#[derive(Clone, Default)]
pub struct MemoryKeyRingStore {
    state: Arc<Mutex<State>>,
    instance: String,
}

impl MemoryKeyRingStore {
    /// Empty tables.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty tables whose rows do not reference their key. The protocol loses rows on it, which a
    /// simulation has to find.
    #[must_use]
    pub fn without_foreign_key() -> Self {
        let store = Self::default();
        store.state().without_foreign_key = true;
        store
    }

    /// The same tables, used by the instance `name`.
    #[must_use]
    pub fn for_instance(&self, name: impl Into<String>) -> Self {
        Self {
            state: Arc::clone(&self.state),
            instance: name.into(),
        }
    }

    /// The events since the last call.
    #[must_use]
    pub fn take_events(&self) -> Vec<MemoryEvent> {
        std::mem::take(&mut self.state().events)
    }

    /// Every change that a [`MemoryKeyChangeLog`] recorded and its step committed.
    #[must_use]
    pub fn changes(&self) -> Vec<KeyChange> {
        self.state().changes.clone()
    }

    /// The keys of `ring` as they are now.
    #[must_use]
    pub fn keys(&self, ring: &RingName) -> Vec<StoredKey> {
        self.state()
            .rings
            .get(ring)
            .map(|ring| ring.keys.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Whether `ring` has an unanswered request for a rotation.
    #[must_use]
    pub fn rotation_requested(&self, ring: &RingName) -> bool {
        self.state()
            .rings
            .get(ring)
            .is_some_and(|ring| ring.requested)
    }

    fn root_key_since(&self, ring: &RingName) -> Option<Timestamp> {
        self.state()
            .rings
            .get(ring)
            .and_then(|ring| ring.root_key_since)
    }

    /// The rows of `ring`.
    #[must_use]
    pub fn rows(&self, ring: &RingName) -> MemorySealedRows {
        MemorySealedRows {
            store: self.clone(),
            ring: ring.clone(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn lock(&self, ring: &RingName) -> Option<OwnedMutexGuard<()>> {
        let lock = self
            .state()
            .rings
            .get(ring)
            .map(|ring| Arc::clone(&ring.lock))?;
        Some(lock.lock_owned().await)
    }
}

impl ManagedKeys<MemoryKeyRingStore> {
    /// Every key of the ring now, as [`ManagedKeys::lookup_keys_on`] reads them from PostgreSQL.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::NoActiveKey`] for a ring without keys and
    /// [`ManagedKeyError::UnopenableKey`] when no root key opens a key that rows may name.
    pub fn lookup_keys_now(&self) -> Result<RingKeys, ManagedKeyError> {
        self.open_for_lookup(&self.store().keys(self.ring()))
    }
}

impl KeyRingStore for MemoryKeyRingStore {
    type Step = MemoryKeyRingStep;

    async fn load(&self, ring: &RingName) -> Result<Vec<StoredKey>, ManagedKeyError> {
        yield_now().await;
        self.state()
            .event(&self.instance, ring, MemoryEventKind::Refresh);
        Ok(self.keys(ring))
    }

    async fn request_rotation(
        &self,
        ring: &RingName,
    ) -> Result<Option<RotationRequest>, ManagedKeyError> {
        yield_now().await;
        let Some(_lock) = self.lock(ring).await else {
            return Ok(None);
        };
        let mut state = self.state();
        let Some(found) = state.rings.get_mut(ring) else {
            return Ok(None);
        };
        let prepared = found
            .keys
            .values()
            .any(|key| key.state == KeyState::Prepared);
        if found.requested || prepared {
            return Ok(Some(RotationRequest::AlreadyRunning));
        }
        found.requested = true;
        state.event(&self.instance, ring, MemoryEventKind::RequestRotation);
        Ok(Some(RotationRequest::Accepted))
    }

    async fn begin(
        &self,
        ring: &RingName,
        time: PassTime,
    ) -> Result<MemoryKeyRingStep, ManagedKeyError> {
        yield_now().await;
        self.state().rings.entry(ring.clone()).or_default();
        let lock = self.lock(ring).await;
        Ok(MemoryKeyRingStep {
            store: self.clone(),
            ring: ring.clone(),
            now: match time {
                PassTime::At(at) => at,
                PassTime::StoreClock => SystemClock.now(),
            },
            staged: Vec::new(),
            _lock: lock,
        })
    }
}

enum Staged {
    Insert(StoredKey),
    Activate(i32, Timestamp),
    Rewrap(i32, Vec<u8>, Timestamp),
    Delete(i32),
    Reseal(String, MemoryRow),
    Change(KeyChange),
}

/// A step that holds the lock of one ring and applies its changes at the commit.
pub struct MemoryKeyRingStep {
    store: MemoryKeyRingStore,
    ring: RingName,
    now: Timestamp,
    staged: Vec<Staged>,
    _lock: Option<OwnedMutexGuard<()>>,
}

impl MemoryKeyRingStep {
    fn apply(&mut self) {
        let mut state = self.store.state();
        if let Some(ring) = state.rings.get_mut(&self.ring) {
            ring.root_key_since.get_or_insert(self.now);
        }
        for staged in std::mem::take(&mut self.staged) {
            let Some(ring) = state.rings.get_mut(&self.ring) else {
                return;
            };
            let event = match staged {
                Staged::Insert(key) => {
                    let prepared = key.state == KeyState::Prepared;
                    let version = key.version;
                    ring.keys.insert(version, key);
                    if prepared {
                        ring.requested = false;
                    }
                    prepared.then_some(MemoryEventKind::CommitPrepare(version))
                }
                Staged::Activate(version, at) => {
                    for key in ring.keys.values_mut() {
                        if key.state == KeyState::Active {
                            key.state = KeyState::Retiring;
                            key.state_changed_at = at;
                        } else if key.version == version {
                            key.state = KeyState::Active;
                            key.state_changed_at = at;
                        }
                    }
                    Some(MemoryEventKind::CommitActivate(version))
                }
                Staged::Rewrap(version, wrapped, at) => {
                    ring.root_key_since = Some(at);
                    if let Some(key) = ring.keys.get_mut(&version) {
                        key.wrapped = wrapped;
                    }
                    None
                }
                Staged::Delete(version) => {
                    ring.deleting.remove(&version);
                    ring.keys.remove(&version);
                    Some(MemoryEventKind::CommitDelete {
                        version,
                        deleted: true,
                    })
                }
                Staged::Reseal(id, row) => {
                    ring.locked_rows.remove(&id);
                    ring.rows.insert(id.clone(), row);
                    Some(MemoryEventKind::CommitReseal(id))
                }
                Staged::Change(change) => {
                    state.changes.push(change);
                    None
                }
            };
            if let Some(event) = event {
                state.event(&self.store.instance, &self.ring, event);
            }
        }
    }
}

impl Drop for MemoryKeyRingStep {
    fn drop(&mut self) {
        let mut state = self.store.state();
        let Some(ring) = state.rings.get_mut(&self.ring) else {
            return;
        };
        for staged in &self.staged {
            match staged {
                Staged::Delete(version) => {
                    ring.deleting.remove(version);
                }
                Staged::Reseal(id, _) => {
                    ring.locked_rows.remove(id);
                }
                Staged::Insert(_)
                | Staged::Activate(..)
                | Staged::Rewrap(..)
                | Staged::Change(_) => {}
            }
        }
    }
}

impl KeyRingStep for MemoryKeyRingStep {
    async fn ring(&mut self) -> Result<RingState, ManagedKeyError> {
        yield_now().await;
        Ok(RingState {
            rotation_requested: self.store.rotation_requested(&self.ring),
            root_key_since: self.store.root_key_since(&self.ring).unwrap_or(self.now),
            keys: self.store.keys(&self.ring),
            now: self.now,
        })
    }

    async fn insert_key(&mut self, key: &StoredKey) -> Result<(), ManagedKeyError> {
        yield_now().await;
        let keys = self.store.keys(&self.ring);
        let clashes = keys.iter().any(|other| {
            other.version == key.version
                || (key.state == KeyState::Active && other.state == KeyState::Active)
        });
        if clashes {
            return Err(ManagedKeyError::Storage("the key already exists".into()));
        }
        self.staged.push(Staged::Insert(key.clone()));
        Ok(())
    }

    async fn activate(&mut self, version: i32, at: Timestamp) -> Result<(), ManagedKeyError> {
        yield_now().await;
        let prepared = self
            .store
            .keys(&self.ring)
            .iter()
            .any(|key| key.version == version && key.state == KeyState::Prepared);
        if !prepared {
            return Err(ManagedKeyError::MissingKey {
                ring: self.ring.to_string(),
                version,
            });
        }
        self.staged.push(Staged::Activate(version, at));
        Ok(())
    }

    async fn rewrap(
        &mut self,
        version: i32,
        wrapped: &[u8],
        at: Timestamp,
    ) -> Result<(), ManagedKeyError> {
        yield_now().await;
        self.staged
            .push(Staged::Rewrap(version, wrapped.to_vec(), at));
        Ok(())
    }

    async fn delete_key(&mut self, version: i32) -> Result<DeleteOutcome, ManagedKeyError> {
        yield_now().await;
        let mut state = self.store.state();
        let foreign_key = !state.without_foreign_key;
        let Some(ring) = state.rings.get_mut(&self.ring) else {
            return Ok(DeleteOutcome::Deleted);
        };
        let retiring = ring
            .keys
            .get(&version)
            .is_some_and(|key| key.state == KeyState::Retiring);
        if !retiring {
            return Ok(DeleteOutcome::Deleted);
        }
        if foreign_key && ring.references(version) {
            let event = MemoryEventKind::CommitDelete {
                version,
                deleted: false,
            };
            state.event(&self.store.instance, &self.ring, event);
            return Ok(DeleteOutcome::InUse);
        }
        if foreign_key {
            ring.deleting.insert(version);
        }
        self.staged.push(Staged::Delete(version));
        Ok(DeleteOutcome::Deleted)
    }

    async fn commit(mut self) -> Result<(), ManagedKeyError> {
        yield_now().await;
        self.apply();
        Ok(())
    }
}

/// The rows of one ring in a [`MemoryKeyRingStore`], and the [`SealedRows`] port on them.
#[derive(Clone)]
pub struct MemorySealedRows {
    store: MemoryKeyRingStore,
    ring: RingName,
}

impl MemorySealedRows {
    /// Reads one row.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<MemoryRow> {
        let state = self.store.state();
        state.rings.get(&self.ring)?.rows.get(id).cloned()
    }

    /// Inserts or replaces a row.
    ///
    /// # Errors
    ///
    /// [`RowWriteError::KeyGone`] when the ring does not hold the version of `row`.
    pub async fn put(&self, id: &str, row: MemoryRow) -> Result<(), RowWriteError> {
        yield_now().await;
        while self.is_locked(id, row.key_version) {
            yield_now().await;
        }
        let version = row.key_version;
        let mut state = self.store.state();
        let foreign_key = !state.without_foreign_key;
        let Some(ring) = state.rings.get_mut(&self.ring) else {
            return Err(RowWriteError::KeyGone);
        };
        let stored = !foreign_key || ring.keys.contains_key(&version);
        if stored {
            ring.rows.insert(id.to_owned(), row);
        }
        let event = MemoryEventKind::StoreRow {
            row: id.to_owned(),
            version,
            stored,
        };
        state.event(&self.store.instance, &self.ring, event);
        if stored {
            Ok(())
        } else {
            Err(RowWriteError::KeyGone)
        }
    }

    /// The id and key version of every row.
    #[must_use]
    pub fn versions(&self) -> BTreeMap<String, i32> {
        let state = self.store.state();
        state
            .rings
            .get(&self.ring)
            .map_or_else(BTreeMap::new, |ring| {
                ring.rows
                    .iter()
                    .map(|(id, row)| (id.clone(), row.key_version))
                    .collect()
            })
    }

    fn is_locked(&self, id: &str, version: i32) -> bool {
        let state = self.store.state();
        state
            .rings
            .get(&self.ring)
            .is_some_and(|ring| ring.locked_rows.contains(id) || ring.deleting.contains(&version))
    }
}

impl SealedRows<MemoryKeyRingStep> for MemorySealedRows {
    type Cursor = String;

    async fn count_by_version(
        &self,
        _step: &mut MemoryKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        yield_now().await;
        let mut counts = BTreeMap::new();
        for version in self.versions().into_values() {
            *counts.entry(version).or_default() += 1;
        }
        Ok(counts)
    }

    async fn reseal(
        &self,
        step: &mut MemoryKeyRingStep,
        keys: &RingKeys,
        after: Option<&String>,
        limit: u32,
    ) -> Result<ResealBatch<String>, ManagedKeyError> {
        yield_now().await;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut state = self.store.state();
        let Some(ring) = state.rings.get_mut(&self.ring) else {
            return Ok(ResealBatch {
                resealed: 0,
                unopenable: 0,
                next: None,
            });
        };
        let selected: Vec<(String, MemoryRow)> = ring
            .rows
            .iter()
            .filter(|(id, row)| {
                after.is_none_or(|after| *id > after) && row.key_version < keys.active_version()
            })
            .take(limit)
            .map(|(id, row)| (id.clone(), row.clone()))
            .collect();
        let next = (selected.len() == limit)
            .then(|| selected.last().map(|(id, _)| id.clone()))
            .flatten();
        let mut batch = ResealBatch {
            resealed: 0,
            unopenable: 0,
            next,
        };
        for (id, row) in selected {
            let sealed = keys
                .cipher()
                .decrypt(&row)
                .and_then(|secrets| keys.cipher().encrypt(row.scope_id, &secrets));
            if let Ok(sealed) = sealed {
                ring.locked_rows.insert(id.clone());
                step.staged.push(Staged::Reseal(id, sealed));
                batch.resealed += 1;
            } else {
                batch.unopenable += 1;
            }
        }
        Ok(batch)
    }
}

/// Keeps the changes of committed steps, see [`MemoryKeyRingStore::changes`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryKeyChangeLog;

impl KeyChangeLog<MemoryKeyRingStep> for MemoryKeyChangeLog {
    async fn record(
        &self,
        step: &mut MemoryKeyRingStep,
        change: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        yield_now().await;
        step.staged.push(Staged::Change(change.clone()));
        Ok(())
    }
}
