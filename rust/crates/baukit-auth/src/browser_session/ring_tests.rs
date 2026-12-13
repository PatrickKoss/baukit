//! The ring that seals the sessions of a test, in memory or on PostgreSQL.

use std::error::Error;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, KeyRingStore, KeyRotation, ManagedKeyError, ManagedKeys,
    MemoryKeyRingStore, PassTime, PostgresKeyRingStore, RingName, RootKey, RotationSchedule,
};
use sqlx::PgPool;

#[path = "../../tests/support/migrations.rs"]
mod merged;
pub(super) use merged::migrations;

use super::{
    BrowserSessionRows,
    crypto::{self, CryptoError},
    store::{PostgresSessionStore, SessionRow},
};

type TestError = Box<dyn Error + Send + Sync>;

pub(super) struct NoLog;

impl<Step: Send> KeyChangeLog<Step> for NoLog {
    async fn record(&self, _: &mut Step, _: &KeyChange) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

/// Keys of the session ring on `store`, with a cache of their own.
pub(super) fn keys<S: KeyRingStore>(store: S) -> Result<ManagedKeys<S>, TestError> {
    let root = RootKey::new(LiveSecret::fixed(Secret::new(STANDARD.encode([9_u8; 32]))));
    Ok(ManagedKeys::new(store, RingName::new("sessions")?, root))
}

/// Keys of an in-memory ring that has its first key.
pub(super) async fn memory_keys()
-> Result<(MemoryKeyRingStore, ManagedKeys<MemoryKeyRingStore>), TestError> {
    let store = MemoryKeyRingStore::new();
    let keys = keys(store.clone())?;
    let rows = store.rows(keys.ring());
    KeyRotation::new(keys.clone(), rows, NoLog, RotationSchedule::default())?
        .start(PassTime::StoreClock)
        .await?;
    Ok((store, keys))
}

/// The PostgreSQL session store, with the first key of its ring.
pub(super) async fn postgres_store(pool: &PgPool) -> Result<PostgresSessionStore, TestError> {
    let keys = keys(PostgresKeyRingStore::new(pool.clone()))?;
    KeyRotation::new(
        keys.clone(),
        BrowserSessionRows,
        NoLog,
        RotationSchedule::default(),
    )?
    .start(PassTime::StoreClock)
    .await?;
    Ok(PostgresSessionStore::new(pool.clone(), keys))
}

/// Opens a token of `row` with the key that its version names.
pub(super) async fn opened<S: KeyRingStore>(
    keys: &ManagedKeys<S>,
    row: &SessionRow,
    field: &'static str,
) -> Result<String, TestError> {
    let tokens = row
        .tokens
        .as_ref()
        .ok_or(CryptoError::MissingField(field))?;
    let keys = keys
        .keys_for(tokens.key_version)
        .await?
        .ok_or("the key of the row is gone")?;
    Ok(crypto::open(keys.cipher(), row, field)?.to_string())
}
