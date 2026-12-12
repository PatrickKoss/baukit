use baukit_credential_vault::{
    CredentialSecrets, EncryptedCredentials,
    managed::{BoxError, KeyRingStore, ManagedKeyError, ManagedKeys, RingKeys, RootKey},
};
use uuid::Uuid;

use crate::support::secret;

pub fn replaced_root(current: u8, previous: u8) -> RootKey {
    RootKey::with_previous(secret(current), secret(previous)).expect("one configuration")
}

pub fn seal(keys: &RingKeys, value: &[u8]) -> EncryptedCredentials {
    let secrets = CredentialSecrets::new()
        .with("token", value.to_vec())
        .expect("secret");
    keys.cipher()
        .encrypt(Uuid::from_u128(1), &secrets)
        .expect("seal")
}

pub fn opened(keys: &RingKeys, row: &EncryptedCredentials) -> Vec<u8> {
    let secrets = keys.cipher().decrypt(row).expect("the key of the row");
    secrets.get("token").expect("field").to_vec()
}

/// Opens a row as a request handler does.
pub async fn read<S, F>(keys: &ManagedKeys<S>, row: F) -> Result<Option<Vec<u8>>, ManagedKeyError>
where
    S: KeyRingStore,
    F: AsyncFn() -> Result<Option<EncryptedCredentials>, BoxError>,
{
    let found = keys.open_row(|| row(), |row| row.key_version).await?;
    Ok(found.map(|(row, keys)| opened(&keys, &row)))
}
