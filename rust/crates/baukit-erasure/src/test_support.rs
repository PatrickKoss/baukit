//! Erasure hash keys for the tests of products and crates, behind the `test-support` feature.

use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, ManagedKeyError, MemoryKeyRingStore, PassTime, RootKey,
};
use baukit_jobs::MemoryJobStore;
use sqlx::PgPool;

use crate::{ErasureHashKeys, MemoryErasureStore};

/// 32 bytes in standard base64, for tests only.
const TEST_ROOT_KEY: &str = "ERERERERERERERERERERERERERERERERERERERERERE=";

/// Drops every change of a key.
#[derive(Clone, Copy, Debug, Default)]
pub struct IgnoredKeyChanges;

impl<S: Send> KeyChangeLog<S> for IgnoredKeyChanges {
    async fn record(&self, _step: &mut S, _change: &KeyChange) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

/// The public root key of every test ring.
#[must_use]
pub fn test_root_key() -> RootKey {
    RootKey::new(LiveSecret::fixed(Secret::new(TEST_ROOT_KEY.to_owned())))
}

/// The hash keys in the database of `pool`, with their first key. The migrations must have run.
///
/// # Errors
///
/// The errors of [`KeyRotation::start`](baukit_credential_vault::managed::KeyRotation::start).
pub async fn started_hash_keys(pool: &PgPool) -> Result<ErasureHashKeys, ManagedKeyError> {
    let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    keys.rotation(IgnoredKeyChanges)?
        .start(PassTime::StoreClock)
        .await?;
    Ok(keys)
}

/// An empty memory store whose ring has its first key.
///
/// # Errors
///
/// The errors of [`KeyRotation::start`](baukit_credential_vault::managed::KeyRotation::start).
pub async fn started_memory_store(
    jobs: MemoryJobStore,
) -> Result<MemoryErasureStore, ManagedKeyError> {
    let keys = ErasureHashKeys::in_memory(MemoryKeyRingStore::new(), test_root_key())?;
    let store = MemoryErasureStore::new(jobs, keys);
    store
        .hash_key_rotation()?
        .start(PassTime::StoreClock)
        .await?;
    Ok(store)
}
