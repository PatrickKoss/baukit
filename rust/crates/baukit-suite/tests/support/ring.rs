//! The suite ring of a test database.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::managed::{
    DATA_KEYS_MIGRATION_SQL, KeyChange, KeyChangeLog, KeyRingStore, KeyRotation, ManagedKeyError,
    ManagedKeys, PassTime, PostgresKeyRingStep, PostgresKeyRingStore, ResealBatch, RingKeys,
    RingName, RootKey, RotationSchedule, SealedRows,
};
use baukit_suite::adapters::postgres::SUITE_SECRET_RING;
use sqlx::PgPool;

const MIGRATIONS: [&str; 7] = [
    DATA_KEYS_MIGRATION_SQL,
    include_str!("../../migrations/008_suite_data_keys.sql"),
    include_str!("../../migrations/009_suite_data_keys_validate.sql"),
    include_str!("../../migrations/010_suite_link_data_key_index.sql"),
    include_str!("../../migrations/011_suite_request_verifier_data_key_index.sql"),
    include_str!("../../migrations/012_suite_request_secret_data_key_index.sql"),
    include_str!("../../migrations/013_suite_link_withheld.sql"),
];

pub struct NoLog;

impl<Step: Send> KeyChangeLog<Step> for NoLog {
    async fn record(&self, _: &mut Step, _: &KeyChange) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

struct NoRows;

impl SealedRows<PostgresKeyRingStep> for NoRows {
    type Cursor = ();

    async fn count_by_version(
        &self,
        _: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        Ok(BTreeMap::new())
    }

    async fn reseal(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &RingKeys,
        _: Option<&()>,
        _: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        })
    }
}

/// Keys of the suite ring on `store`, with a cache of their own.
pub fn keys<S: KeyRingStore>(store: S) -> Result<ManagedKeys<S>, ManagedKeyError> {
    let root = RootKey::new(LiveSecret::fixed(Secret::new(STANDARD.encode([9_u8; 32]))));
    Ok(ManagedKeys::new(
        store,
        RingName::new(SUITE_SECRET_RING)?,
        root,
    ))
}

pub fn postgres_keys(pool: &PgPool) -> Result<ManagedKeys<PostgresKeyRingStore>, ManagedKeyError> {
    keys(PostgresKeyRingStore::new(pool.clone()))
}

/// Applies the migrations after 007 and makes the first key of the ring.
pub async fn migrate(pool: &PgPool) -> Result<(), ManagedKeyError> {
    for migration in MIGRATIONS {
        sqlx::raw_sql(migration)
            .execute(pool)
            .await
            .map_err(|error| ManagedKeyError::Storage(error.to_string().into()))?;
    }
    KeyRotation::new(
        postgres_keys(pool)?,
        NoRows,
        NoLog,
        RotationSchedule::default(),
    )?
    .start(PassTime::StoreClock)
    .await?;
    Ok(())
}
