use aws_lc_rs::{
    digest,
    rand::{SecureRandom as _, SystemRandom},
};
use thiserror::Error;

use super::{
    ApiTokenError, ApiTokenStoreError, BASE62, BASE62_LEN, DEFAULT_API_TOKEN_MARKER,
    DISPLAY_PREFIX_LENGTH, GeneratedApiToken, SECRET_LENGTH,
};

/// Presentation format of a personal access token.
///
/// A token is a marker followed by 32 base62 characters. The marker makes a
/// leaked token searchable and lets an inbound request pick the token path
/// without trying to parse a JWT first. Products pick their own marker; the
/// default is [`DEFAULT_API_TOKEN_MARKER`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiTokenFormat {
    marker: String,
}

impl Default for ApiTokenFormat {
    fn default() -> Self {
        Self {
            marker: DEFAULT_API_TOKEN_MARKER.to_owned(),
        }
    }
}

impl ApiTokenFormat {
    /// Creates a format with a product-specific marker.
    ///
    /// The marker must be non-empty ASCII alphanumerics ending in `_`, so it
    /// cannot collide with the base62 body and stays safe in a header.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenFormatError::MissingSeparator`] when `marker` does not end
    /// in `_`, and [`ApiTokenFormatError::InvalidMarker`] when the part before it is
    /// empty or contains anything other than ASCII alphanumerics.
    pub fn new(marker: impl Into<String>) -> Result<Self, ApiTokenFormatError> {
        let marker = marker.into();
        let Some(body) = marker.strip_suffix('_') else {
            return Err(ApiTokenFormatError::MissingSeparator);
        };
        if body.is_empty() || !body.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(ApiTokenFormatError::InvalidMarker);
        }
        Ok(Self { marker })
    }

    /// Returns the marker every token of this format starts with.
    #[must_use]
    pub fn marker(&self) -> &str {
        &self.marker
    }

    /// Returns whether a presented bearer credential claims this format.
    ///
    /// This is a cheap routing check on the marker only. It says nothing about
    /// whether the token is well formed, known, or still valid.
    #[must_use]
    pub fn claims_format(&self, presented: &str) -> bool {
        presented.starts_with(&self.marker)
    }

    /// Returns whether a presented credential has the exact shape of a token.
    #[must_use]
    pub fn is_well_formed(&self, presented: &str) -> bool {
        well_formed_bytes(self.marker.as_bytes(), presented.as_bytes(), SECRET_LENGTH)
    }

    /// Generates a token secret, hash, and display prefix without a store.
    ///
    /// Uses the system CSPRNG and rejection sampling. Show the secret once in
    /// the creation response. Store only [`GeneratedApiToken::secret_hash`]
    /// and optionally [`GeneratedApiToken::display_prefix`]. Look up presented
    /// credentials by `hash_api_token(presented)`, as [`ApiTokenVerifier`](crate::ApiTokenVerifier) does.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenError::Storage`] when the system CSPRNG cannot supply bytes.
    pub fn generate_secret(&self) -> Result<GeneratedApiToken, ApiTokenError> {
        let secret = self.generate(&SystemRandom::new())?;
        let secret_hash = hash_api_token(&secret);
        let display_prefix = self.display_prefix(&secret).to_owned();
        Ok(GeneratedApiToken {
            secret,
            secret_hash,
            display_prefix,
        })
    }

    /// Generates one token secret from the system CSPRNG.
    ///
    /// Bytes at or above the largest multiple of 62 are drawn again rather than
    /// reduced, so every alphabet character stays equally likely. Taking the
    /// remainder directly would make the first eight characters slightly more
    /// common.
    fn generate(&self, random: &SystemRandom) -> Result<String, ApiTokenError> {
        let target_len = self.marker.len() + SECRET_LENGTH;
        let mut secret = String::with_capacity(target_len);
        secret.push_str(&self.marker);
        let mut buffer = [0_u8; SECRET_LENGTH];
        while secret.len() < target_len {
            random.fill(&mut buffer).map_err(|_| {
                ApiTokenError::Storage(ApiTokenStoreError::internal(
                    "system randomness is unavailable",
                ))
            })?;
            push_unbiased_base62(&mut secret, &buffer, target_len)?;
        }
        Ok(secret)
    }

    /// Returns the leading characters safe to store and display.
    fn display_prefix<'a>(&self, secret: &'a str) -> &'a str {
        &secret[..self.marker.len() + DISPLAY_PREFIX_LENGTH]
    }
}

fn base62_char(digit: u8) -> Result<char, ApiTokenError> {
    BASE62
        .get(usize::from(digit))
        .map(|byte| char::from(*byte))
        .ok_or_else(|| {
            ApiTokenError::Storage(ApiTokenStoreError::internal(
                "base62 digit is outside the alphabet",
            ))
        })
}

/// Failure raised while configuring a token marker.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum ApiTokenFormatError {
    /// The marker did not end in `_`.
    #[error("API token marker must end in an underscore")]
    MissingSeparator,
    /// The marker was empty or contained non-alphanumeric characters.
    #[error("API token marker must be non-empty ASCII alphanumerics")]
    InvalidMarker,
}

/// Hashes a presented token exactly the way the service stores it.
///
/// Adapters and migrations that need the stored form of a known secret use
/// this; nothing else should hash tokens by hand.
#[must_use]
pub fn hash_api_token(presented: &str) -> Vec<u8> {
    digest::digest(&digest::SHA256, presented.as_bytes())
        .as_ref()
        .to_vec()
}

const BASE62_REJECTION_LIMIT: u8 = u8::MAX / BASE62_LEN * BASE62_LEN;

fn push_unbiased_base62(
    secret: &mut String,
    bytes: &[u8],
    target_len: usize,
) -> Result<(), ApiTokenError> {
    for &byte in bytes {
        if byte < BASE62_REJECTION_LIMIT && secret.len() < target_len {
            secret.push(base62_char(byte % BASE62_LEN)?);
        }
    }
    Ok(())
}

fn well_formed_bytes(marker: &[u8], bytes: &[u8], secret_length: usize) -> bool {
    bytes.len() == marker.len() + secret_length
        && bytes.starts_with(marker)
        && bytes
            .get(marker.len()..)
            .is_some_and(|body| body.iter().all(u8::is_ascii_alphanumeric))
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn rejection_limit_and_sampling_skip_biased_bytes_and_stop_at_target_len() {
        assert_eq!(BASE62_REJECTION_LIMIT, 248);
        let mut secret = String::from("bk_");
        push_unbiased_base62(&mut secret, &[BASE62_REJECTION_LIMIT, 255, 0, 1, 2], 5)
            .expect("sampling");
        assert_eq!(secret, "bk_01");
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const MAX_INPUT: usize = 8;
    const MARKER: &[u8] = b"bk_";
    const SHORT_SECRET: usize = 4;

    /// K-07: for any byte input up to 8 bytes, the `bk_` marker and a 4-byte
    /// secret, the shape kernel behind `is_well_formed` never panics and
    /// accepts iff the length, marker prefix and alphanumeric body all match.
    /// The kernel is generic in the secret length. Unwind 9.
    /// Bounds: inputs of 0 to 8 bytes, a 4-byte secret, unwind 9.
    /// Guards: baukit_auth::api_token::format::well_formed_bytes
    /// Mutant: crates/baukit-auth/src/api_token/format.rs: `bytes.len() == marker.len()` -> `bytes.len() >= marker.len()`
    #[kani::proof]
    #[kani::unwind(9)]
    fn well_formed_bytes_matches_the_token_shape() {
        let bytes: [u8; MAX_INPUT] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= MAX_INPUT);
        let Some(input) = bytes.get(..len) else {
            return;
        };
        let expected = len == MARKER.len() + SHORT_SECRET
            && input.starts_with(MARKER)
            && input
                .iter()
                .skip(MARKER.len())
                .all(|byte| byte.is_ascii_alphanumeric());
        assert_eq!(well_formed_bytes(MARKER, input, SHORT_SECRET), expected);
        kani::cover!(expected);
    }
}
