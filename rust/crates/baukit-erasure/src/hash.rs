//! Keyed hashes of subjects and idempotency keys. Stores keep hashes, never the values.

use std::collections::BTreeSet;

use aws_lc_rs::{digest, hmac};
use baukit_credential_vault::managed::{
    KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PostgresKeyRingStep,
    PostgresKeyRingStore, RingKeys, RingName, RootKey, RotationSchedule,
};
use sqlx::PgPool;

use crate::ErasureError;
use crate::postgres::ErasureHashRows;

/// The ring of data keys that hashes subjects and idempotency keys.
pub const ERASURE_HASH_RING: &str = "erasure_hashes";

pub(crate) const SUBJECT_DOMAIN: &[u8] = b"erasure-subject\0";
pub(crate) const KEY_DOMAIN: &[u8] = b"erasure-key\0";
pub(crate) const OPERATOR_KEY_DOMAIN: &[u8] = b"erasure-operator-key\0";

/// The managed keys of the ring [`ERASURE_HASH_RING`].
///
/// A fence or a receipt keeps the version of the key that hashed it, and a lookup hashes under
/// every key of the ring. So a rotation never hides a fence. A hash cannot move to another key
/// without its subject, so an old key stays until no fence and no operation names it.
pub struct ErasureHashKeys<S = PostgresKeyRingStore> {
    keys: ManagedKeys<S>,
}

impl<S> Clone for ErasureHashKeys<S> {
    fn clone(&self) -> Self {
        Self {
            keys: self.keys.clone(),
        }
    }
}

impl<S> ErasureHashKeys<S> {
    pub(crate) fn on(store: S, root: RootKey) -> Result<Self, ManagedKeyError> {
        let ring = RingName::new(ERASURE_HASH_RING)?;
        Ok(Self {
            keys: ManagedKeys::new(store, ring, root),
        })
    }

    /// The ring, for example to request a rotation.
    #[must_use]
    pub const fn managed(&self) -> &ManagedKeys<S> {
        &self.keys
    }
}

impl ErasureHashKeys {
    /// Keeps the ring in the database of `pool`, which must also hold the erasure tables.
    ///
    /// # Errors
    ///
    /// The errors of [`RingName::new`].
    pub fn new(pool: PgPool, root: RootKey) -> Result<Self, ManagedKeyError> {
        Self::on(PostgresKeyRingStore::new(pool), root)
    }

    /// The loop that creates the first key, rotates on request and deletes keys without rows.
    ///
    /// Call [`KeyRotation::start`] before the first erasure, guarded write or fence check, which
    /// all fail while the ring has no key. The ring never rotates on its own, because every
    /// rotation leaves one more key that a fence can keep for years.
    ///
    /// # Errors
    ///
    /// The errors of [`KeyRotation::new`].
    pub fn rotation<L: KeyChangeLog<PostgresKeyRingStep>>(
        &self,
        log: L,
    ) -> Result<KeyRotation<PostgresKeyRingStore, ErasureHashRows, L>, ManagedKeyError> {
        KeyRotation::new(self.keys.clone(), ErasureHashRows, log, on_request())
    }
}

/// Rotates only when someone asks for it.
pub(crate) fn on_request() -> RotationSchedule {
    RotationSchedule {
        rotate_after: None,
        ..RotationSchedule::default()
    }
}

/// A hash and the version of the key that made it.
pub(crate) struct KeyedHash {
    pub(crate) version: i32,
    pub(crate) bytes: Vec<u8>,
}

/// The hash of a value for a new row.
pub(crate) fn active_hash(
    keys: &RingKeys,
    domain: &[u8],
    input: &str,
) -> Result<KeyedHash, ErasureError> {
    let version = keys.active_version();
    let key = keys
        .expose(version)
        .ok_or_else(|| ManagedKeyError::MissingKey {
            ring: keys.ring().to_string(),
            version,
        })?;
    Ok(KeyedHash {
        version,
        bytes: keyed_hash(key, domain, input),
    })
}

/// The hash of a value under every key of the ring, for a lookup.
pub(crate) fn every_hash(keys: &RingKeys, domain: &[u8], input: &str) -> Vec<Vec<u8>> {
    keys.versions()
        .filter_map(|version| keys.expose(version))
        .map(|key| keyed_hash(key, domain, input))
        .collect()
}

/// Names the lock on a value. No key goes into it, so instances that know different keys of the
/// ring still exclude each other.
pub(crate) fn lock_id(domain: &[u8], input: &str) -> i64 {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(domain);
    context.update(input.as_bytes());
    let digest = context.finish();
    let mut id = [0; size_of::<i64>()];
    for (target, byte) in id.iter_mut().zip(digest.as_ref()) {
        *target = *byte;
    }
    i64::from_be_bytes(id)
}

/// The lock on the idempotency `key` of `subject`. A key is visible ASCII, so the separator keeps
/// two pairs from sharing one input.
pub(crate) fn key_lock_id(subject: &str, key: &str) -> i64 {
    lock_id(KEY_DOMAIN, &format!("{key}\0{subject}"))
}

/// The locks on `subjects` in the order every transaction takes them: ascending lock id, each once.
pub(crate) fn subject_lock_ids(subjects: &[&str]) -> BTreeSet<i64> {
    subjects
        .iter()
        .map(|subject| lock_id(SUBJECT_DOMAIN, subject))
        .collect()
}

fn keyed_hash(key: &[u8], domain: &[u8], input: &str) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    let mut context = hmac::Context::with_key(&key);
    context.update(domain);
    context.update(input.as_bytes());
    context.sign().as_ref().to_vec()
}
