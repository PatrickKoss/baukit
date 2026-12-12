use std::fmt;

use aws_lc_rs::rand::SystemRandom;
use baukit_config::{LiveSecret, LiveSecretGroup};
use zeroize::Zeroizing;

use super::{ManagedKeyError, RingName};
use crate::{
    CredentialVaultError, EncryptedField, KEY_LENGTH, NONCE_LENGTH,
    cipher::{KeyMaterial, open_field, parse_key, random_bytes, seal_field},
};

const TAG_LENGTH: usize = 16;
const ASSOCIATED_DATA_PREFIX: &[u8] = b"baukit-credential-vault/data-key/v1\0";

/// Length in bytes of a wrapped data key: the nonce, the key and the authentication tag.
pub const WRAPPED_KEY_LENGTH: usize = NONCE_LENGTH + KEY_LENGTH + TAG_LENGTH;

/// The key that wraps the data keys, read from its [`LiveSecret`]s on every use.
///
/// Each value is 32 bytes of standard base64, as `openssl rand -base64 32` prints them. To replace
/// the root key, put the old value into `previous` and the new one into `current`. The next pass
/// of the rotation wraps every data key with the new one. `previous` may equal `current`.
#[derive(Clone)]
pub struct RootKey {
    secrets: Secrets,
    random: SystemRandom,
}

#[derive(Clone)]
enum Secrets {
    Current(LiveSecret),
    WithPrevious(LiveSecretGroup<2>),
}

/// A data key and whether the current root key opened it.
pub(crate) struct Unwrapped {
    pub(crate) key: KeyMaterial,
    pub(crate) by_current: bool,
}

impl RootKey {
    /// A root key that has no predecessor.
    #[must_use]
    pub fn new(current: LiveSecret) -> Self {
        Self {
            secrets: Secrets::Current(current),
            random: SystemRandom::new(),
        }
    }

    /// A root key and the one it replaced.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::RootKeyGroup`] when the secrets come from separate configuration loads,
    /// because one read could then return two versions of the same key.
    pub fn with_previous(
        current: LiveSecret,
        previous: LiveSecret,
    ) -> Result<Self, ManagedKeyError> {
        Ok(Self {
            secrets: Secrets::WithPrevious(LiveSecretGroup::new([current, previous])?),
            random: SystemRandom::new(),
        })
    }

    fn read(&self) -> Result<(KeyMaterial, Option<KeyMaterial>), ManagedKeyError> {
        let parse =
            |encoded: &str| parse_key(encoded.trim()).map_err(|_| ManagedKeyError::InvalidRootKey);
        match &self.secrets {
            Secrets::Current(current) => Ok((parse(current.current().expose())?, None)),
            Secrets::WithPrevious(group) => {
                let version = group.current();
                let [current, previous] = version.expose();
                Ok((parse(current)?, Some(parse(previous)?)))
            }
        }
    }

    /// Makes a random data key and returns it wrapped.
    pub(crate) fn new_data_key(
        &self,
        ring: &RingName,
        version: i32,
    ) -> Result<Vec<u8>, ManagedKeyError> {
        let key = Zeroizing::new(random_bytes::<KEY_LENGTH>(&self.random)?);
        self.wrap(ring, version, &key)
    }

    pub(crate) fn wrap(
        &self,
        ring: &RingName,
        version: i32,
        data_key: &[u8; KEY_LENGTH],
    ) -> Result<Vec<u8>, ManagedKeyError> {
        let (current, _) = self.read()?;
        let aad = associated_data(ring, version);
        let sealed = seal_field(&self.random, &current, &aad, data_key)?;
        Ok([sealed.nonce, sealed.ciphertext].concat())
    }

    /// Opens a wrapped data key. `None` means that neither root key opens it.
    pub(crate) fn unwrap_key(
        &self,
        ring: &RingName,
        version: i32,
        wrapped: &[u8],
    ) -> Result<Option<Unwrapped>, ManagedKeyError> {
        let (current, previous) = self.read()?;
        let aad = associated_data(ring, version);
        let opened = |root: &KeyMaterial| open_data_key(root, &aad, wrapped);
        if let Ok(key) = opened(&current) {
            return Ok(Some(Unwrapped {
                key,
                by_current: true,
            }));
        }
        Ok(previous
            .and_then(|root| opened(&root).ok())
            .map(|key| Unwrapped {
                key,
                by_current: false,
            }))
    }
}

impl fmt::Debug for RootKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("RootKey").finish_non_exhaustive()
    }
}

fn open_data_key(
    root: &KeyMaterial,
    aad: &[u8],
    wrapped: &[u8],
) -> Result<KeyMaterial, CredentialVaultError> {
    let (nonce, ciphertext) = wrapped
        .split_at_checked(NONCE_LENGTH)
        .ok_or(CredentialVaultError::DecryptionFailed)?;
    let field = EncryptedField {
        ciphertext: ciphertext.to_vec(),
        nonce: nonce.to_vec(),
    };
    let plaintext = Zeroizing::new(open_field(root, aad, &field)?);
    let bytes = <[u8; KEY_LENGTH]>::try_from(plaintext.as_slice())
        .map_err(|_| CredentialVaultError::DecryptionFailed)?;
    KeyMaterial::new(bytes)
}

/// The version is fixed width and the ring name comes last, so no two pairs give the same bytes.
fn associated_data(ring: &RingName, version: i32) -> Vec<u8> {
    [
        ASSOCIATED_DATA_PREFIX,
        &version.to_be_bytes(),
        ring.as_str().as_bytes(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use baukit_config::Secret;
    use proptest::prelude::*;

    use super::*;

    fn secret(byte: u8) -> LiveSecret {
        LiveSecret::fixed(Secret::new(STANDARD.encode([byte; KEY_LENGTH])))
    }

    fn ring(name: &str) -> RingName {
        RingName::new(name).expect("ring name")
    }

    proptest! {
        #[test]
        fn a_wrapped_key_opens_only_in_its_ring_and_version(
            names in ("[a-z][a-z0-9_]{0,12}", "[a-z][a-z0-9_]{0,12}"),
            versions in (1..i32::MAX, 1..i32::MAX),
            data_key in any::<[u8; KEY_LENGTH]>(),
        ) {
            let root = RootKey::new(secret(1));
            let (home, other) = (ring(&names.0), ring(&names.1));
            let wrapped = root.wrap(&home, versions.0, &data_key).expect("wrap");
            prop_assert_eq!(wrapped.len(), WRAPPED_KEY_LENGTH);
            let opened = root.unwrap_key(&home, versions.0, &wrapped).expect("root key");
            let opened = opened.expect("its own place");
            prop_assert_eq!(opened.key.bytes(), &data_key);
            if names.0 != names.1 {
                prop_assert!(root.unwrap_key(&other, versions.0, &wrapped).expect("root key").is_none());
            }
            if versions.0 != versions.1 {
                prop_assert!(root.unwrap_key(&home, versions.1, &wrapped).expect("root key").is_none());
            }
        }

        #[test]
        fn a_changed_byte_or_a_cut_never_opens(
            at in 0..WRAPPED_KEY_LENGTH,
            flip in 1..=u8::MAX,
            data_key in any::<[u8; KEY_LENGTH]>(),
        ) {
            let root = RootKey::new(secret(1));
            let home = ring("home");
            let wrapped = root.wrap(&home, 1, &data_key).expect("wrap");
            let mut changed = wrapped.clone();
            changed[at] ^= flip;
            prop_assert!(root.unwrap_key(&home, 1, &changed).expect("root key").is_none());
            prop_assert!(root.unwrap_key(&home, 1, &wrapped[..at]).expect("root key").is_none());
        }
    }

    #[test]
    fn the_previous_root_key_opens_and_the_current_one_wraps() {
        let home = ring("home");
        let wrapped = RootKey::new(secret(1))
            .wrap(&home, 1, &[9; KEY_LENGTH])
            .expect("wrap");
        let replaced = RootKey::with_previous(secret(2), secret(1)).expect("group");

        let opened = replaced
            .unwrap_key(&home, 1, &wrapped)
            .expect("root key")
            .expect("previous");
        assert!(!opened.by_current);

        let again = replaced.wrap(&home, 1, opened.key.bytes()).expect("wrap");
        let only_new = RootKey::new(secret(2));
        assert!(
            only_new
                .unwrap_key(&home, 1, &again)
                .expect("root key")
                .expect("current")
                .by_current
        );
        assert!(
            only_new
                .unwrap_key(&home, 1, &wrapped)
                .expect("root key")
                .is_none()
        );
    }

    #[test]
    fn a_malformed_root_key_is_an_error_that_does_not_show_it() {
        let root = RootKey::new(LiveSecret::fixed(Secret::new("c2hvcnQ=".to_owned())));
        let error = root
            .wrap(&ring("home"), 1, &[0; KEY_LENGTH])
            .expect_err("too short");
        assert!(matches!(error, ManagedKeyError::InvalidRootKey));
        assert!(!format!("{error:?} {error} {root:?}").contains("c2hvcnQ"));
    }
}
