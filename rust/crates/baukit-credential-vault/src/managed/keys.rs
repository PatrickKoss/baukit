use std::{
    future::Future,
    sync::{Arc, PoisonError, RwLock},
};

use tokio::sync::Mutex;

use super::{
    BoxError, KeyRingStore, KeyState, ManagedKeyError, RingKeys, RingName, RootKey,
    RotationRequest, RowWriteError, StoredKey, metrics,
};

const STORE_ATTEMPTS: usize = 3;
const OPEN_ATTEMPTS: usize = 2;

/// The keys of one ring for the code that seals and opens rows.
///
/// Clones share the cache. [`KeyRotation::run_refresh`](super::KeyRotation::run_refresh) keeps it
/// fresh. A stale cache costs one more query and never a row, because an unknown version makes
/// [`ManagedKeys::keys_for`] read the table.
///
/// Code that looks rows up by a keyed hash has no unknown version that would tell it. It reads the
/// ring in the transaction of the lookup instead, with [`ManagedKeys::lookup_keys_on`].
pub struct ManagedKeys<S> {
    shared: Arc<Shared<S>>,
}

struct Shared<S> {
    store: S,
    ring: RingName,
    root: RootKey,
    cache: RwLock<Option<Arc<RingKeys>>>,
    refreshing: Mutex<()>,
}

impl<S> Clone for ManagedKeys<S> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<S> ManagedKeys<S> {
    /// Names a ring and starts with an empty cache, which the first use fills.
    #[must_use]
    pub fn new(store: S, ring: RingName, root: RootKey) -> Self {
        metrics::describe(&ring);
        crate::metrics::describe();
        Self {
            shared: Arc::new(Shared {
                store,
                ring,
                root,
                cache: RwLock::new(None),
                refreshing: Mutex::new(()),
            }),
        }
    }

    /// The name of the ring.
    #[must_use]
    pub fn ring(&self) -> &RingName {
        &self.shared.ring
    }

    pub(crate) fn store(&self) -> &S {
        &self.shared.store
    }

    pub(crate) fn root(&self) -> &RootKey {
        &self.shared.root
    }

    fn cached(&self) -> Option<Arc<RingKeys>> {
        self.shared
            .cache
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Opens the ring as the transaction of a lookup read it.
    ///
    /// A key that does not open is an error, because the lookup would miss its rows without a
    /// sign. Only a prepared key may stay closed, since no row names it yet.
    pub(crate) fn open_for_lookup(
        &self,
        stored: &[StoredKey],
    ) -> Result<RingKeys, ManagedKeyError> {
        let known = self.cached();
        let keys = RingKeys::open(self.ring(), stored, self.root(), known.as_deref())?
            .ok_or_else(|| ManagedKeyError::NoActiveKey(self.ring().to_string()))?;
        for key in stored.iter().filter(|key| key.state != KeyState::Prepared) {
            keys.require(key.version)?;
        }
        Ok(keys)
    }
}

impl<S: KeyRingStore> ManagedKeys<S> {
    /// Reads the key table once and replaces the whole cache.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::NoActiveKey`] for a ring without keys,
    /// [`ManagedKeyError::InvalidRootKey`] and [`ManagedKeyError::Storage`]. A key that no root key
    /// opens is no error here. Its use is one.
    pub async fn refresh(&self) -> Result<Arc<RingKeys>, ManagedKeyError> {
        let _one_at_a_time = self.shared.refreshing.lock().await;
        let stored = self.shared.store.load(self.ring()).await?;
        let known = self.cached();
        let keys = RingKeys::open(self.ring(), &stored, self.root(), known.as_deref())?
            .map(Arc::new)
            .ok_or_else(|| ManagedKeyError::NoActiveKey(self.ring().to_string()))?;
        *self
            .shared
            .cache
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&keys));
        Ok(keys)
    }

    /// Keys whose active key can seal, from the cache or else from the table.
    ///
    /// Call it once before a transaction that seals or opens rows. A transaction that meets an empty
    /// cache needs a second connection of the pool, which a full pool does not have.
    ///
    /// # Errors
    ///
    /// The errors of [`ManagedKeys::refresh`], and [`ManagedKeyError::UnopenableKey`] when no root
    /// key opens the active key.
    pub async fn active_keys(&self) -> Result<Arc<RingKeys>, ManagedKeyError> {
        if let Some(keys) = self.cached()
            && keys.holds(keys.active_version())
        {
            return Ok(keys);
        }
        let keys = self.refresh().await?;
        if keys.require(keys.active_version())? {
            return Ok(keys);
        }
        Err(ManagedKeyError::NoActiveKey(self.ring().to_string()))
    }

    /// Keys that open rows of `version`. An unknown version reads the table. `None` means that the
    /// ring does not hold the version, so the row was sealed again since the caller read it.
    ///
    /// # Errors
    ///
    /// The errors of [`ManagedKeys::refresh`], and [`ManagedKeyError::UnopenableKey`] when no root
    /// key opens this version.
    pub async fn keys_for(&self, version: i32) -> Result<Option<Arc<RingKeys>>, ManagedKeyError> {
        if let Some(keys) = self.cached()
            && keys.holds(version)
        {
            return Ok(Some(keys));
        }
        let keys = self.refresh().await?;
        Ok(keys.require(version)?.then_some(keys))
    }

    /// Reads a row and the keys that open it.
    ///
    /// `read` loads the row and `version` names its key. When the key is gone, the rotation has
    /// sealed the row again in between, so this reads the row a second time.
    ///
    /// # Errors
    ///
    /// The errors of [`ManagedKeys::keys_for`], [`ManagedKeyError::Storage`] when `read` fails and
    /// [`ManagedKeyError::MissingKey`] when the second read still names a missing key.
    pub async fn open_row<R, F, Fut>(
        &self,
        read: F,
        version: impl Fn(&R) -> i32,
    ) -> Result<Option<(R, Arc<RingKeys>)>, ManagedKeyError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<Option<R>, BoxError>>,
    {
        let mut missing = 0;
        for _ in 0..OPEN_ATTEMPTS {
            let Some(row) = read().await.map_err(ManagedKeyError::Storage)? else {
                return Ok(None);
            };
            missing = version(&row);
            if let Some(keys) = self.keys_for(missing).await? {
                return Ok(Some((row, keys)));
            }
        }
        Err(ManagedKeyError::MissingKey {
            ring: self.ring().to_string(),
            version: missing,
        })
    }

    /// Seals and stores a row.
    ///
    /// `write` seals with the active key of the keys it gets and writes the ciphertext and
    /// [`RingKeys::active_version`] in one statement. When the foreign key refuses the version, the
    /// keys are read again and `write` runs again. PostgreSQL aborts the transaction of the refused
    /// statement, so `write` has to contain the whole transaction or a savepoint.
    ///
    /// # Errors
    ///
    /// The errors of [`ManagedKeys::active_keys`], [`ManagedKeyError::Storage`] when `write` fails
    /// for another reason, and [`ManagedKeyError::KeyGone`] when every attempt met a deleted key.
    pub async fn store_row<T, F, Fut>(&self, write: F) -> Result<T, ManagedKeyError>
    where
        F: Fn(Arc<RingKeys>) -> Fut,
        Fut: Future<Output = Result<T, RowWriteError>>,
    {
        let mut keys = self.active_keys().await?;
        for _ in 0..STORE_ATTEMPTS {
            match write(keys).await {
                Ok(stored) => return Ok(stored),
                Err(RowWriteError::KeyGone) => {
                    self.refresh().await?;
                    keys = self.active_keys().await?;
                }
                Err(RowWriteError::Other(error)) => return Err(ManagedKeyError::Storage(error)),
            }
        }
        Err(ManagedKeyError::KeyGone(self.ring().to_string()))
    }

    /// Asks for a new key, which the next passes make and activate.
    ///
    /// [`RotationRequest::AlreadyRunning`] means that a key is on its way to activation and that
    /// this request changed nothing.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::NoActiveKey`] when the ring does not exist and
    /// [`ManagedKeyError::Storage`].
    pub async fn request_rotation(&self) -> Result<RotationRequest, ManagedKeyError> {
        self.shared
            .store
            .request_rotation(self.ring())
            .await?
            .ok_or_else(|| ManagedKeyError::NoActiveKey(self.ring().to_string()))
    }
}
