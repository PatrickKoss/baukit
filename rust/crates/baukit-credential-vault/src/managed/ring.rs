use std::{collections::BTreeMap, fmt};

use uuid::Uuid;

use super::{KeyState, ManagedKeyError, RootKey, StoredKey, metrics};
use crate::{CredentialCipher, KEY_LENGTH, SealedCredentials, cipher::KeyMaterial};

const MAX_NAME_BYTES: usize = 48;

/// The name of a ring of data keys, such as `credentials`.
///
/// It labels metrics, so the product writes it in code or configuration.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RingName(String);

impl RingName {
    /// Checks and wraps a name.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::InvalidRingName`] unless the name is lowercase snake case of at most 48
    /// bytes, so that an audit key has room for the name and a prefix or a version.
    pub fn new(name: impl Into<String>) -> Result<Self, ManagedKeyError> {
        let name = name.into();
        let valid = name.len() <= MAX_NAME_BYTES
            && name.starts_with(|first: char| first.is_ascii_lowercase())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if valid {
            Ok(Self(name))
        } else {
            Err(ManagedKeyError::InvalidRingName)
        }
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RingName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The opened keys of one ring at one moment.
pub struct RingKeys {
    ring: RingName,
    cipher: CredentialCipher,
    unopenable: Vec<i32>,
    outdated_wraps: Vec<i32>,
}

impl RingKeys {
    /// Opens `stored`. Returns `None` for an empty ring.
    ///
    /// The key of a version never changes. So a version that `known` already holds stays usable
    /// while this instance lacks the root key that wraps it now.
    pub(crate) fn open(
        ring: &RingName,
        stored: &[StoredKey],
        root: &RootKey,
        known: Option<&Self>,
    ) -> Result<Option<Self>, ManagedKeyError> {
        let Some(active) = stored.iter().find(|key| key.state == KeyState::Active) else {
            if stored.is_empty() {
                metrics::unopenable_keys(ring, 0);
                return Ok(None);
            }
            return Err(ManagedKeyError::NoActiveKey(ring.to_string()));
        };
        let mut keys = BTreeMap::new();
        let mut unopenable = Vec::new();
        let mut outdated_wraps = Vec::new();
        for StoredKey {
            version, wrapped, ..
        } in stored
        {
            let opened = match root.unwrap_key(ring, *version, wrapped)? {
                Some(unwrapped) => {
                    if !unwrapped.by_current {
                        outdated_wraps.push(*version);
                    }
                    Some(unwrapped.key)
                }
                None => {
                    tracing::error!(%ring, version, "no root key opens a data key");
                    unopenable.push(*version);
                    known
                        .and_then(|keys| keys.cipher.key(*version))
                        .map(|key| KeyMaterial::new(*key.bytes()))
                        .transpose()?
                }
            };
            if let Some(key) = opened {
                keys.insert(*version, key);
            }
        }
        metrics::unopenable_keys(ring, unopenable.len());
        Ok(Some(Self {
            ring: ring.clone(),
            cipher: CredentialCipher::from_keys(active.version, keys),
            unopenable,
            outdated_wraps,
        }))
    }

    /// The ring of these keys.
    #[must_use]
    pub const fn ring(&self) -> &RingName {
        &self.ring
    }

    /// The version that seals new rows. Store it next to the ciphertext.
    #[must_use]
    pub const fn active_version(&self) -> i32 {
        self.cipher.active_version()
    }

    /// Whether a row of this version opens with these keys.
    #[must_use]
    pub fn holds(&self, version: i32) -> bool {
        self.cipher.key(version).is_some()
    }

    /// Every version these keys hold, in ascending order.
    pub fn versions(&self) -> impl Iterator<Item = i32> {
        self.cipher.known_versions()
    }

    /// Seals with the active key and opens with any key of the ring.
    #[must_use]
    pub const fn cipher(&self) -> &CredentialCipher {
        &self.cipher
    }

    /// Opens a record and seals it with the active key, for an adapter of
    /// [`SealedRows::reseal`](super::SealedRows::reseal). `None` when the record does not open.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::Cipher`] when the system cannot seal.
    pub fn seal_again(
        &self,
        sealed: &SealedCredentials,
    ) -> Result<Option<SealedCredentials>, ManagedKeyError> {
        let Ok(secrets) = self.cipher.open_record(sealed) else {
            return Ok(None);
        };
        Ok(Some(self.cipher.seal_record(sealed.scope_id, &secrets)?))
    }

    /// Does what [`RingKeys::seal_again`] does for a record of
    /// [`CredentialCipher::seal_record_for`]. Read `owner_id` in the query that reads the record. A
    /// record whose owner changed in the table does not open and gives `None`.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::Cipher`] when the system cannot seal.
    pub fn seal_again_for(
        &self,
        owner_id: Uuid,
        sealed: &SealedCredentials,
    ) -> Result<Option<SealedCredentials>, ManagedKeyError> {
        let Ok(secrets) = self.cipher.open_record_for(owner_id, sealed) else {
            return Ok(None);
        };
        let again = self
            .cipher
            .seal_record_for(owner_id, sealed.scope_id, &secrets)?;
        Ok(Some(again))
    }

    /// Deliberately exposes the raw key of a version, for a ring that does not seal with
    /// [`CredentialCipher`], such as one of keyed hashes.
    #[must_use]
    pub fn expose(&self, version: i32) -> Option<&[u8; KEY_LENGTH]> {
        self.cipher.key(version).map(KeyMaterial::bytes)
    }

    /// Versions that a root key other than the current one wraps.
    pub(crate) fn outdated_wraps(&self) -> &[i32] {
        &self.outdated_wraps
    }

    /// An error for the first key that no root key opens.
    pub(crate) fn require_all(&self) -> Result<(), ManagedKeyError> {
        match self.unopenable.first() {
            Some(&version) => Err(self.unopenable_error(version)),
            None => Ok(()),
        }
    }

    /// Whether these keys open `version`, or an error when the key exists but does not open.
    pub(crate) fn require(&self, version: i32) -> Result<bool, ManagedKeyError> {
        if self.holds(version) {
            return Ok(true);
        }
        if self.unopenable.contains(&version) {
            return Err(self.unopenable_error(version));
        }
        Ok(false)
    }

    fn unopenable_error(&self, version: i32) -> ManagedKeyError {
        ManagedKeyError::UnopenableKey {
            ring: self.ring.to_string(),
            version,
        }
    }
}

impl fmt::Debug for RingKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RingKeys")
            .field("ring", &self.ring)
            .field("cipher", &self.cipher)
            .field("unopenable", &self.unopenable)
            .finish_non_exhaustive()
    }
}
