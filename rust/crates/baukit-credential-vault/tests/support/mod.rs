use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, Secret};
use baukit_core::clock::Timestamp;
use baukit_credential_vault::{
    CredentialSecrets, EncryptedCredentials,
    managed::{BoxError, KeyRingStore, ManagedKeyError, ManagedKeys, RingKeys, RingName, RootKey},
};
use uuid::Uuid;

pub const RING: &str = "credentials";
pub const HOUR: i64 = 60 * 60;
pub const DAY: i64 = 24 * HOUR;
const START: i64 = 1_800_000_000;

pub fn ring() -> RingName {
    RingName::new(RING).expect("ring name")
}

pub fn secret(byte: u8) -> LiveSecret {
    LiveSecret::fixed(Secret::new(STANDARD.encode([byte; 32])))
}

pub fn root(byte: u8) -> RootKey {
    RootKey::new(secret(byte))
}

pub fn replaced_root(current: u8, previous: u8) -> RootKey {
    RootKey::with_previous(secret(current), secret(previous)).expect("one configuration")
}

pub fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(START + seconds).expect("timestamp")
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
