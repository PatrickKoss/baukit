//! The tokens of a connection as the vault holds them.

use std::time::Duration;

use aws_lc_rs::digest::{Context, SHA256};
use baukit_credential_vault::{CredentialSecrets, CredentialVaultError};
use jiff::{SignedDuration, Timestamp};

use super::answer::ProviderTokens;

/// Name of the secret field with the access token.
pub const ACCESS_TOKEN: &str = "access_token";
/// Name of the secret field with the refresh token.
pub const REFRESH_TOKEN: &str = "refresh_token";
/// Name of the secret field with the end of the access token, as RFC 3339 text.
pub const ACCESS_EXPIRES_AT: &str = "access_expires_at";
/// Name of the secret field with the time from which the access token is renewed, as RFC 3339 text.
pub const ACCESS_RENEW_AT: &str = "access_renew_at";

/// The four fields that a renewal writes. Other fields of a scope stay as they are.
const FIELDS: [&str; 4] = [
    ACCESS_TOKEN,
    REFRESH_TOKEN,
    ACCESS_EXPIRES_AT,
    ACCESS_RENEW_AT,
];

const RENEW_BEFORE_EXPIRY: Duration = Duration::from_secs(5 * 60);
/// An access token of 5 minutes is renewed after 3 minutes and 45 seconds, not at once.
const SHARE_BEFORE_EXPIRY: u32 = 4;

const DIGEST_DOMAIN: &[u8] = b"baukit token renewal v1";

/// SHA-256 of the tokens of one scope. It tells whether two reads saw the same tokens, also after
/// the vault sealed them again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TokensDigest(pub [u8; 32]);

impl TokensDigest {
    pub(super) fn of(secrets: &CredentialSecrets) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(DIGEST_DOMAIN);
        for field in FIELDS {
            let value = secrets.get(field);
            context.update(&[u8::from(value.is_some())]);
            let value = value.unwrap_or_default();
            context.update(&u64::try_from(value.len()).unwrap_or(u64::MAX).to_be_bytes());
            context.update(value);
        }
        let mut digest = [0; 32];
        digest.copy_from_slice(context.finish().as_ref());
        Self(digest)
    }
}

/// New tokens with the times that count from their arrival.
pub(super) struct Granted {
    tokens: ProviderTokens,
    times: Option<(Timestamp, Timestamp)>,
}

impl Granted {
    pub(super) fn at(now: Timestamp, tokens: ProviderTokens) -> Self {
        let times = tokens.lifetime.and_then(|lifetime| {
            let before = RENEW_BEFORE_EXPIRY.min(lifetime / SHARE_BEFORE_EXPIRY);
            let end = |time: Duration| {
                let time = SignedDuration::try_from(time).ok()?;
                now.checked_add(time).ok()
            };
            Some((end(lifetime)?, end(lifetime.saturating_sub(before))?))
        });
        Self { tokens, times }
    }

    /// `previous` with the new tokens. Without a new refresh token the old one stays.
    pub(super) fn onto(
        &self,
        previous: &CredentialSecrets,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        let mut secrets = CredentialSecrets::new();
        for name in previous.field_names().filter(|name| !FIELDS.contains(name)) {
            if let Some(value) = previous.get(name) {
                secrets.insert(name, value)?;
            }
        }
        secrets.insert(ACCESS_TOKEN, self.tokens.access.as_bytes())?;
        let refresh = self.tokens.refresh.as_ref().map(|token| token.as_bytes());
        if let Some(refresh) = refresh.or_else(|| previous.get(REFRESH_TOKEN)) {
            secrets.insert(REFRESH_TOKEN, refresh)?;
        }
        if let Some((expires_at, renew_at)) = self.times {
            secrets.insert(ACCESS_EXPIRES_AT, expires_at.to_string())?;
            secrets.insert(ACCESS_RENEW_AT, renew_at.to_string())?;
        }
        Ok(secrets)
    }
}

impl ProviderTokens {
    /// The secrets to store when the owner connects, with the field names that a renewal reads.
    ///
    /// Add further fields of the product to the result. A renewal keeps them. Without a lifetime the
    /// access token counts as valid until the provider refuses it.
    ///
    /// # Errors
    ///
    /// [`CredentialVaultError::InvalidConfiguration`] for an empty access token.
    pub fn into_secrets(self, now: Timestamp) -> Result<CredentialSecrets, CredentialVaultError> {
        Granted::at(now, self).onto(&CredentialSecrets::new())
    }
}

fn time(secrets: &CredentialSecrets, field: &str) -> Option<Timestamp> {
    std::str::from_utf8(secrets.get(field)?).ok()?.parse().ok()
}

/// Whether to renew before a call. Secrets without times are not due: the provider decides.
pub(super) fn is_due(secrets: &CredentialSecrets, now: Timestamp) -> bool {
    let renew_at = time(secrets, ACCESS_RENEW_AT).or_else(|| {
        let before = SignedDuration::try_from(RENEW_BEFORE_EXPIRY).ok()?;
        time(secrets, ACCESS_EXPIRES_AT)?.checked_sub(before).ok()
    });
    renew_at.is_some_and(|renew_at| renew_at <= now)
}

pub(super) fn is_valid(secrets: &CredentialSecrets, now: Timestamp) -> bool {
    time(secrets, ACCESS_EXPIRES_AT).is_some_and(|expires_at| now < expires_at)
}

pub(super) fn refresh_token(secrets: &CredentialSecrets) -> Option<&str> {
    std::str::from_utf8(secrets.get(REFRESH_TOKEN)?).ok()
}
