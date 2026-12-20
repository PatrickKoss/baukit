//! Opaque random tokens, their wire form and their hashes.

use std::fmt;

use aws_lc_rs::digest::{SHA256, digest};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_core::rng::SecretRng;
use subtle::ConstantTimeEq as _;

use super::OAuthStateError;

/// Random bytes behind every state, binding and PKCE verifier (256 bits).
pub const TOKEN_BYTES: usize = 32;
/// Length of a token in unpadded URL-safe base64.
pub const TOKEN_CHARS: usize = 43;

/// SHA-256 of a token. The store keeps only these for state and binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash(pub [u8; 32]);

impl TokenHash {
    fn of(token: &str) -> Self {
        let mut bytes = [0_u8; 32];
        bytes.copy_from_slice(digest(&SHA256, token.as_bytes()).as_ref());
        Self(bytes)
    }

    /// Compares two hashes in constant time.
    #[must_use]
    pub fn matches(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl fmt::Debug for TokenHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TokenHash(..)")
    }
}

pub(crate) fn random_token(random: &impl SecretRng) -> Result<String, OAuthStateError> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    random
        .fill_secret(&mut bytes)
        .map_err(|_| OAuthStateError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

const fn has_token_length(raw: &str) -> bool {
    raw.len() == TOKEN_CHARS
}

fn parse_token(raw: &str) -> Result<String, OAuthStateError> {
    if !has_token_length(raw) {
        return Err(OAuthStateError::Malformed);
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| OAuthStateError::Malformed)?;
    if decoded.len() != TOKEN_BYTES {
        return Err(OAuthStateError::Malformed);
    }
    Ok(raw.to_owned())
}

macro_rules! secret_token {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(String);

        impl $name {
            /// Parses the wire form: 43 characters of unpadded URL-safe base64.
            ///
            /// # Errors
            ///
            /// [`OAuthStateError::Malformed`] for any other input.
            pub fn parse(raw: &str) -> Result<Self, OAuthStateError> {
                parse_token(raw).map(Self)
            }

            /// The wire form, for the URL or the cookie.
            #[must_use]
            pub fn expose(&self) -> &str {
                &self.0
            }

            /// SHA-256 of the wire form.
            #[must_use]
            pub fn hash(&self) -> TokenHash {
                TokenHash::of(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    };
}

secret_token!(
    /// The opaque `state` query parameter.
    OAuthState
);
secret_token!(
    /// The browser binding carried in the `__Host-` cookie.
    BrowserBinding
);

impl OAuthState {
    pub(crate) fn generate(random: &impl SecretRng) -> Result<Self, OAuthStateError> {
        random_token(random).map(Self)
    }
}

impl BrowserBinding {
    pub(crate) fn generate(random: &impl SecretRng) -> Result<Self, OAuthStateError> {
        random_token(random).map(Self)
    }
}

/// PKCE code verifier (RFC 7636). Sent only to the provider's token endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceVerifier(String);

impl PkceVerifier {
    pub(crate) fn generate(random: &impl SecretRng) -> Result<Self, OAuthStateError> {
        random_token(random).map(Self)
    }

    /// Wraps a verifier read back from a store.
    #[must_use]
    pub fn from_stored(value: String) -> Self {
        Self(value)
    }

    /// The verifier for the token request.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The `S256` challenge for the authorize URL.
    #[must_use]
    pub fn challenge(&self) -> String {
        URL_SAFE_NO_PAD.encode(digest(&SHA256, self.0.as_bytes()))
    }
}

impl fmt::Debug for PkceVerifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PkceVerifier(..)")
    }
}

/// Name of the binding cookie. `__Host-` pins it to this origin, `Path=/` and `Secure`.
pub const OAUTH_BINDING_COOKIE: &str = "__Host-baukit-oauth";

/// Finds the binding cookie's raw value in one `Cookie` header line.
#[must_use]
pub fn binding_from_cookie_header(header: &str) -> Option<&str> {
    header.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == OAUTH_BINDING_COOKIE).then_some(value)
    })
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const FILLER: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    /// K-18: for every input of 0 to 44 characters, the gate in front of the
    /// decoder in `parse_token` passes iff the length is exactly 43. Canonical
    /// base64url acceptance at that length is checked by the
    /// `oauth_state_parse` fuzz oracle, since CBMC cannot bound the decoder.
    /// No loops run, so no unwind bound is set.
    /// Bounds: inputs of 0 to 44 characters, no loops.
    /// Guards: baukit_integrations::oauth_state::token::has_token_length
    /// Mutant: crates/baukit-integrations/src/oauth_state/token.rs: `raw.len() == TOKEN_CHARS` -> `raw.len() <= TOKEN_CHARS`
    #[kani::proof]
    fn token_length_gate_admits_only_43_characters() {
        let len: usize = kani::any();
        kani::assume(len <= FILLER.len());
        let Some(raw) = FILLER.get(..len) else {
            return;
        };
        assert_eq!(has_token_length(raw), len == TOKEN_CHARS);
        kani::cover!(len == TOKEN_CHARS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_length_gate_admits_only_exact_token_length() {
        assert!(has_token_length(&"A".repeat(TOKEN_CHARS)));
        assert!(!has_token_length(""));
        assert!(!has_token_length(&"A".repeat(TOKEN_CHARS - 1)));
        assert!(!has_token_length(&"A".repeat(TOKEN_CHARS + 1)));
    }
}
