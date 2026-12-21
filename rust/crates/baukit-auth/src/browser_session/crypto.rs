use aws_lc_rs::{
    digest,
    rand::{SecureRandom as _, SystemRandom},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_credential_vault::{
    CredentialCipher, CredentialSecrets, CredentialVaultError, EncryptedField, NONCE_LENGTH,
    SealedCredentials,
    managed::{ManagedKeyError, RingKeys},
};
use std::collections::BTreeMap;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::store::SessionRow;
use crate::secret::constant_time_eq;

const SECRET_BYTES: usize = 32;
const ENCODED_SECRET_LENGTH: usize = 43;
const AAD_DOMAIN: &[u8] = b"baukit-auth/browser-session/v1";
const RESERVATION_DOMAIN: &[u8] = b"baukit-auth/browser-session/reservation/v1";

pub(crate) const REFRESH_TOKEN_FIELD: &str = "refresh_token";
pub(crate) const ID_TOKEN_FIELD: &str = "id_token";
pub(crate) const GRACE_ACCESS_TOKEN_FIELD: &str = "grace_access_token";

/// The cookie value: a random 128-bit row id and a 256-bit secret.
#[derive(Clone)]
pub(crate) struct SessionCredential {
    pub(crate) id: Uuid,
    pub(crate) secret: Zeroizing<String>,
}

impl SessionCredential {
    pub(crate) fn generate(random: &SystemRandom) -> Result<Self, CryptoError> {
        let mut id = [0_u8; 16];
        random.fill(&mut id).map_err(|_| CryptoError::Random)?;
        let mut secret = Zeroizing::new([0_u8; SECRET_BYTES]);
        random
            .fill(secret.as_mut())
            .map_err(|_| CryptoError::Random)?;
        Ok(Self {
            id: Uuid::from_bytes(id),
            secret: Zeroizing::new(URL_SAFE_NO_PAD.encode(secret.as_ref())),
        })
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let (id, secret) = value.split_once('.')?;
        if id.len() != 32 || secret.len() != ENCODED_SECRET_LENGTH {
            return None;
        }
        let id = Uuid::try_parse(id).ok()?;
        URL_SAFE_NO_PAD.decode(secret).ok()?;
        Some(Self {
            id,
            secret: Zeroizing::new(secret.to_owned()),
        })
    }

    pub(crate) fn encode(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{}.{}", self.id.simple(), self.secret.as_str()))
    }

    pub(crate) fn secret_hash(&self) -> Vec<u8> {
        digest::digest(&digest::SHA256, self.secret.as_bytes())
            .as_ref()
            .to_vec()
    }

    pub(crate) fn matches(&self, stored_hash: &[u8]) -> bool {
        constant_time_eq(&self.secret_hash(), stored_hash)
    }
}

/// Binds every ciphertext of a row to its id and subject.
pub(crate) fn aad_scope(row_id: Uuid, subject: &str) -> Uuid {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(AAD_DOMAIN);
    context.update(row_id.as_bytes());
    context.update(subject.as_bytes());
    let digest = context.finish();
    leading_uuid(&digest)
}

/// The id of the row that reserves the rotation of `head`.
pub(crate) fn reservation_id(head: Uuid) -> Uuid {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(RESERVATION_DOMAIN);
    context.update(head.as_bytes());
    leading_uuid(&context.finish())
}

fn leading_uuid(digest: &digest::Digest) -> Uuid {
    let mut bytes = [0_u8; 16];
    for (target, source) in bytes.iter_mut().zip(digest.as_ref()) {
        *target = *source;
    }
    Uuid::from_bytes(bytes)
}

/// The tokens of one row before they are sealed.
#[derive(Clone, Copy)]
pub(crate) struct Tokens<'a> {
    pub(crate) refresh_token: &'a str,
    pub(crate) id_token: Option<&'a str>,
    pub(crate) grace_access_token: Option<&'a str>,
}

/// The tokens of one row, sealed as one vault record. Each holds its nonce and ciphertext.
#[derive(Clone)]
pub(crate) struct SealedTokens {
    pub(crate) key_version: i32,
    pub(crate) record_id: Uuid,
    pub(crate) refresh_token: Vec<u8>,
    pub(crate) id_token: Option<Vec<u8>>,
    pub(crate) grace_access_token: Option<Vec<u8>>,
}

impl SealedTokens {
    fn from_record(record: &SealedCredentials) -> Result<Self, CryptoError> {
        let packed = |name: &'static str| record.fields.get(name).map(pack);
        Ok(Self {
            key_version: record.key_version,
            record_id: record.record_id,
            refresh_token: packed(REFRESH_TOKEN_FIELD)
                .ok_or(CryptoError::MissingField(REFRESH_TOKEN_FIELD))?,
            id_token: packed(ID_TOKEN_FIELD),
            grace_access_token: packed(GRACE_ACCESS_TOKEN_FIELD),
        })
    }

    fn record(&self, row_id: Uuid, subject: &str) -> Result<SealedCredentials, CryptoError> {
        let mut fields = BTreeMap::new();
        for (name, packed) in [
            (REFRESH_TOKEN_FIELD, Some(&self.refresh_token)),
            (ID_TOKEN_FIELD, self.id_token.as_ref()),
            (GRACE_ACCESS_TOKEN_FIELD, self.grace_access_token.as_ref()),
        ] {
            if let Some(packed) = packed {
                fields.insert(name.to_owned(), unpack(packed)?);
            }
        }
        Ok(SealedCredentials {
            scope_id: aad_scope(row_id, subject),
            record_id: self.record_id,
            fields,
            key_version: self.key_version,
        })
    }
}

pub(crate) fn seal(
    cipher: &CredentialCipher,
    row_id: Uuid,
    subject: &str,
    tokens: Tokens<'_>,
) -> Result<SealedTokens, CryptoError> {
    let mut secrets = CredentialSecrets::new();
    for (name, token) in [
        (REFRESH_TOKEN_FIELD, Some(tokens.refresh_token)),
        (ID_TOKEN_FIELD, tokens.id_token),
        (GRACE_ACCESS_TOKEN_FIELD, tokens.grace_access_token),
    ] {
        if let Some(token) = token {
            secrets
                .insert(name, token.as_bytes().to_vec())
                .map_err(CryptoError::Vault)?;
        }
    }
    let record = cipher
        .seal_record(aad_scope(row_id, subject), &secrets)
        .map_err(CryptoError::Vault)?;
    SealedTokens::from_record(&record)
}

/// Seals the tokens of a row with the active key. `None` when they do not open.
pub(crate) fn seal_again(
    keys: &RingKeys,
    row_id: Uuid,
    subject: &str,
    tokens: &SealedTokens,
) -> Result<Option<SealedTokens>, ManagedKeyError> {
    let Ok(record) = tokens.record(row_id, subject) else {
        return Ok(None);
    };
    Ok(keys
        .seal_again(&record)?
        .and_then(|record| SealedTokens::from_record(&record).ok()))
}

/// Opens one token of a row. The tokens open as one record, so a dropped or replaced column fails.
pub(crate) fn open(
    cipher: &CredentialCipher,
    row: &SessionRow,
    name: &'static str,
) -> Result<Zeroizing<String>, CryptoError> {
    let tokens = row.tokens.as_ref().ok_or(CryptoError::MissingField(name))?;
    let secrets = cipher
        .open_record(&tokens.record(row.id, &row.subject)?)
        .map_err(CryptoError::Vault)?;
    let value = secrets.get(name).ok_or(CryptoError::MissingField(name))?;
    let text = std::str::from_utf8(value)
        .map_err(|_| CryptoError::Vault(CredentialVaultError::DecryptionFailed))?;
    Ok(Zeroizing::new(text.to_owned()))
}

fn pack(field: &EncryptedField) -> Vec<u8> {
    let mut packed = field.nonce.clone();
    packed.extend_from_slice(&field.ciphertext);
    packed
}

fn unpack(packed: &[u8]) -> Result<EncryptedField, CryptoError> {
    let (nonce, ciphertext) = packed
        .split_at_checked(NONCE_LENGTH)
        .ok_or(CryptoError::Vault(CredentialVaultError::DecryptionFailed))?;
    Ok(EncryptedField {
        ciphertext: ciphertext.to_vec(),
        nonce: nonce.to_vec(),
    })
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CryptoError {
    #[error("system random source failed")]
    Random,
    #[error("sealed row lacks the {0} field")]
    MissingField(&'static str),
    #[error("credential vault failed: {0}")]
    Vault(#[source] CredentialVaultError),
}
