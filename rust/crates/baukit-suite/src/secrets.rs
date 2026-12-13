use std::{collections::BTreeMap, sync::Arc};

use baukit_credential_vault::{
    CredentialCipher, CredentialSecrets, CredentialVaultError, EncryptedField, SealedCredentials,
    managed::{
        KeyRingStore, ManagedKeyError, ManagedKeys, PostgresKeyRingStore, RingKeys, RowWriteError,
    },
};
use uuid::Uuid;

use crate::{domain::EncryptedPayload, ports::SuiteStoreError, services::SuiteServiceError};

pub(crate) const LINK_SECRET: &str = "link_secret";
pub(crate) const PKCE_VERIFIER: &str = "pkce_verifier";

/// Seals and opens the secrets of suite rows. It holds no keys without configured peers.
pub(crate) struct SuiteSecrets<S = PostgresKeyRingStore>(Option<ManagedKeys<S>>);

impl<S> Clone for SuiteSecrets<S> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<S> SuiteSecrets<S> {
    pub(crate) const fn new(keys: Option<ManagedKeys<S>>) -> Self {
        Self(keys)
    }
}

impl<S: KeyRingStore> SuiteSecrets<S> {
    /// Loads the keys once. Call it before a transaction that seals or opens, so that no
    /// transaction holds its connection while it waits for another one to read the keys.
    pub(crate) async fn load(&self) -> Result<(), SuiteServiceError> {
        if let Some(keys) = &self.0 {
            keys.active_keys().await?;
        }
        Ok(())
    }

    /// Runs `write`, which seals a row and stores it in a savepoint, and runs it again with fresh
    /// keys when the store reports [`SuiteStoreError::DataKeyGone`].
    pub(crate) async fn store<T, F, Fut>(&self, write: F) -> Result<T, SuiteServiceError>
    where
        F: Fn(Arc<RingKeys>) -> Fut,
        Fut: Future<Output = Result<T, SuiteServiceError>>,
    {
        let keys = self.0.as_ref().ok_or(SuiteServiceError::Cipher)?;
        keys.store_row(|keys| {
            let written = write(keys);
            async {
                match written.await {
                    Err(SuiteServiceError::Store(SuiteStoreError::DataKeyGone)) => {
                        Err(RowWriteError::KeyGone)
                    }
                    result => Ok(result),
                }
            }
        })
        .await?
    }

    /// Opens one secret of the row `scope_id`. `None` means that the key is gone, so the rotation
    /// sealed the row again since the caller read it.
    pub(crate) async fn open(
        &self,
        scope_id: Uuid,
        field: &str,
        payload: &EncryptedPayload,
    ) -> Result<Option<Vec<u8>>, SuiteServiceError> {
        let keys = self.0.as_ref().ok_or(SuiteServiceError::Cipher)?;
        let Some(keys) = keys.keys_for(payload.key_version).await? else {
            return Ok(None);
        };
        open(keys.cipher(), scope_id, field, payload)
            .map(Some)
            .map_err(|_| SuiteServiceError::Cipher)
    }
}

pub(crate) fn seal(
    keys: &RingKeys,
    scope_id: Uuid,
    field: &str,
    plaintext: &[u8],
) -> Result<EncryptedPayload, SuiteServiceError> {
    let seal = || {
        let secrets = CredentialSecrets::new().with(field, plaintext.to_vec())?;
        payload(keys, field, keys.cipher().seal_record(scope_id, &secrets)?)
    };
    seal().map_err(|_: CredentialVaultError| SuiteServiceError::Cipher)
}

/// Seals a secret with the active key. `None` when it does not open.
pub(crate) fn seal_again(
    keys: &RingKeys,
    scope_id: Uuid,
    field: &str,
    sealed: &EncryptedPayload,
) -> Result<Option<EncryptedPayload>, ManagedKeyError> {
    let again = keys.seal_again(&record(scope_id, field, sealed))?;
    Ok(again
        .map(|record| payload(keys, field, record))
        .transpose()?)
}

fn open(
    cipher: &CredentialCipher,
    scope_id: Uuid,
    field: &str,
    sealed: &EncryptedPayload,
) -> Result<Vec<u8>, CredentialVaultError> {
    cipher
        .open_record(&record(scope_id, field, sealed))?
        .get(field)
        .map(<[u8]>::to_vec)
        .ok_or(CredentialVaultError::DecryptionFailed)
}

fn record(scope_id: Uuid, field: &str, sealed: &EncryptedPayload) -> SealedCredentials {
    SealedCredentials {
        scope_id,
        record_id: sealed.record_id,
        fields: BTreeMap::from([(
            field.to_owned(),
            EncryptedField {
                ciphertext: sealed.ciphertext.clone(),
                nonce: sealed.nonce.clone(),
            },
        )]),
        key_version: sealed.key_version,
    }
}

fn payload(
    keys: &RingKeys,
    field: &str,
    mut record: SealedCredentials,
) -> Result<EncryptedPayload, CredentialVaultError> {
    let sealed = record
        .fields
        .remove(field)
        .ok_or(CredentialVaultError::InvalidConfiguration)?;
    Ok(EncryptedPayload {
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        ring: keys.ring().to_string(),
        key_version: record.key_version,
        record_id: record.record_id,
    })
}
