//! Data keys that rotate without a deploy.
//!
//! A ring is a set of data keys in PostgreSQL. The root key from the configuration wraps each of
//! them. One key is active and seals new rows, older keys open old rows until [`KeyRotation`] has
//! sealed those again. `models/KeyRotation` is the model of this protocol, and its README lists
//! the transactions that this module runs.
//!
//! - [`ManagedKeys`] is what request handlers use. It caches the ring and reads the table again
//!   when a row names a key it does not know.
//! - [`KeyRotation`] changes the ring. Every instance runs it, and the lock on the ring's row lets
//!   one instance at a time take a step.
//! - [`SealedRows`] is the port a product implements for the tables a ring seals.
//! - [`PostgresCredentialVault`] is the [`CredentialVault`](crate::CredentialVault) of a ring.
//! - [`KeyChangeLog`] is the port that writes the audit entry of a state change.
//!
//! ```no_run
//! use baukit_config::LiveSecret;
//! use baukit_credential_vault::managed::{
//!     KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime, PostgresKeyRingStep,
//!     PostgresKeyRingStore, RingName, RootKey, RotationSchedule, SealedRows,
//! };
//! use baukit_runtime::ShutdownToken;
//!
//! async fn rotate(
//!     pool: sqlx::PgPool,
//!     (current, previous): (LiveSecret, LiveSecret),
//!     rows: impl SealedRows<PostgresKeyRingStep>,
//!     log: impl KeyChangeLog<PostgresKeyRingStep>,
//!     shutdown: &ShutdownToken,
//! ) -> Result<(), ManagedKeyError> {
//!     let ring = RingName::new("credentials")?;
//!     let root = RootKey::with_previous(current, previous)?;
//!     let keys = ManagedKeys::new(PostgresKeyRingStore::new(pool), ring, root);
//!     let rotation = KeyRotation::new(keys, rows, log, RotationSchedule::default())?;
//!     rotation.start(PassTime::StoreClock).await?;
//!     let (passes, refreshes) = tokio::join!(
//!         rotation.run("credential_keys", shutdown),
//!         rotation.run_refresh("credential_keys_refresh", shutdown),
//!     );
//!     passes.and(refreshes).expect("loop names that can label a metric");
//!     Ok(())
//! }
//! ```

mod change;
mod error;
mod keys;
#[cfg(feature = "test-support")]
mod memory;
mod metrics;
mod postgres;
mod postgres_vault;
mod ring;
mod root;
mod rotation;
mod rows;
mod schedule;
mod store;

pub use change::{KeyChange, KeyChangeKind, KeyChangeLog};
pub use error::{BoxError, ManagedKeyError, RowWriteError};
pub use keys::ManagedKeys;
#[cfg(feature = "test-support")]
pub use memory::{
    MemoryEvent, MemoryEventKind, MemoryKeyChangeLog, MemoryKeyRingStep, MemoryKeyRingStore,
    MemoryRow, MemorySealedRows,
};
pub use metrics::{
    DATA_KEY_AGE_SECONDS, DATA_KEY_ROOT_KEY_AGE_SECONDS, DATA_KEY_ROTATION_OVERDUE_SECONDS,
    DATA_KEY_ROWS, DATA_KEY_STATE_CHANGES_TOTAL, DATA_KEY_UNOPENABLE_KEYS,
    DATA_KEY_UNOPENABLE_ROWS,
};
pub use postgres::{PostgresKeyRingStep, PostgresKeyRingStore};
pub use postgres_vault::{PostgresCredentialVault, erase_owner_credentials};
pub use ring::{RingKeys, RingName};
pub use root::{RootKey, WRAPPED_KEY_LENGTH};
pub use rotation::{KeyRotation, PassReport};
pub use rows::{RESEAL_BATCH_SIZE, ResealBatch, SealedRows};
pub use schedule::{
    ACTIVATION_WAIT, REFRESH_INTERVAL, RETIREMENT, ROTATE_AFTER, RotationSchedule, ScheduleError,
};
pub use store::{
    DeleteOutcome, KeyRingStep, KeyRingStore, KeyState, PassTime, RingState, RotationRequest,
    StoredKey,
};

/// The reference migration for `baukit_key_rings` and `baukit_data_keys`.
///
/// Copy it into the product's own ordered migrations. The crate never runs it.
pub const DATA_KEYS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0001_baukit_data_keys.sql");

/// The reference migration for the table of [`PostgresCredentialVault`]. It applies after
/// [`DATA_KEYS_MIGRATION_SQL`].
///
/// Add the foreign key to the product's owner table in the product's migration:
///
/// ```sql
/// ALTER TABLE baukit_credentials ADD CONSTRAINT baukit_credentials_owner
///     FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE;
/// ```
///
/// Without it, a token refresh that ends after an erasure stores a working credential of the
/// erased person.
pub const CREDENTIALS_MIGRATION_SQL: &str =
    include_str!("../../migrations/0002_baukit_credentials.sql");

#[cfg(test)]
mod cut_tests;
