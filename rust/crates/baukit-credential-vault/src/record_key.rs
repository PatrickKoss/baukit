use std::collections::BTreeMap;

use aws_lc_rs::rand::SystemRandom;
use zeroize::Zeroizing;

use crate::{
    cipher::{CredentialCipher, KEY_LENGTH, KeyMaterial, random_bytes},
    error::CredentialVaultError,
};

/// A random AES-256 key for the records of one owner. Deleting every copy of it makes them unreadable.
///
/// Seal its bytes with [`CredentialCipher::seal_record_for`] before you store them. The type has no
/// `Debug`, and the bytes are zeroized on drop.
pub struct RecordKey(Zeroizing<[u8; KEY_LENGTH]>);

impl RecordKey {
    /// The key version of every record that [`Self::cipher`] seals.
    pub const VERSION: i32 = 1;

    /// # Errors
    ///
    /// [`CredentialVaultError::InvalidConfiguration`] when the system has no random bytes.
    pub fn generate() -> Result<Self, CredentialVaultError> {
        random_bytes(&SystemRandom::new()).map(|bytes| Self(Zeroizing::new(bytes)))
    }

    /// Reads back what [`Self::as_bytes`] gave.
    ///
    /// # Errors
    ///
    /// [`CredentialVaultError::InvalidConfiguration`] when `bytes` is not 32 bytes long.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CredentialVaultError> {
        <[u8; KEY_LENGTH]>::try_from(bytes)
            .map(|bytes| Self(Zeroizing::new(bytes)))
            .map_err(|_| CredentialVaultError::InvalidConfiguration)
    }

    /// The 32 bytes of the key. Never store them unsealed.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }

    /// The cipher with this key as its only version, [`Self::VERSION`].
    ///
    /// # Errors
    ///
    /// [`CredentialVaultError::InvalidConfiguration`] when AES-256-GCM rejects the key.
    pub fn cipher(&self) -> Result<CredentialCipher, CredentialVaultError> {
        let material = KeyMaterial::new(*self.0)?;
        Ok(CredentialCipher::from_keys(
            Self::VERSION,
            BTreeMap::from([(Self::VERSION, material)]),
        ))
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::CredentialSecrets;

    #[test]
    fn a_stored_key_opens_its_records_and_another_key_does_not() {
        let key = RecordKey::generate().expect("key");
        let owner = Uuid::from_u128(1);
        let secrets = CredentialSecrets::new()
            .with("value", b"x".to_vec())
            .expect("secrets");
        let sealed = key
            .cipher()
            .expect("cipher")
            .seal_record_for(owner, owner, &secrets)
            .expect("seal");
        assert_eq!(sealed.key_version, RecordKey::VERSION);

        let restored = RecordKey::from_bytes(key.as_bytes()).expect("restored key");
        let opened = restored
            .cipher()
            .expect("cipher")
            .open_record_for(owner, &sealed)
            .expect("open");
        assert!(opened == secrets);

        let other = RecordKey::generate().expect("other key");
        assert!(matches!(
            other
                .cipher()
                .expect("cipher")
                .open_record_for(owner, &sealed),
            Err(CredentialVaultError::DecryptionFailed)
        ));
    }

    #[test]
    fn a_key_of_another_length_is_refused() {
        for length in [0, 16, 31, 33] {
            assert!(RecordKey::from_bytes(&vec![1; length]).is_err(), "{length}");
        }
    }
}
