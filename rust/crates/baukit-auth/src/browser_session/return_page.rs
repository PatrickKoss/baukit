//! A page with a one-time code that waits in an encrypted cookie while the person signs in.
//!
//! The browser makes the key and the server stores nothing. The types of this module that hold a
//! route or a key have no `Debug`, and no error names either.

use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey},
    hkdf::{HKDF_SHA256, Salt},
    rand::{SecureRandom as _, SystemRandom},
};
use axum::http::{HeaderMap, HeaderValue};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use serde::Deserialize;
use zeroize::Zeroizing;

use super::cookie::CookieSettings;

/// The longest body of a hold request, in bytes.
pub(crate) const HOLD_BODY_LIMIT: usize = 2048;

const LIFETIME_SECONDS: u32 = 30 * 60;
const MILLISECONDS_PER_SECOND: i64 = 1000;
const MAX_ROUTE_BYTES: usize = 1024;
const RETURN_KEY_LENGTH: usize = 43;
const FORMAT_VERSION: u8 = 1;
const KEY_CONTEXT: &[u8] = b"baukit-auth/browser-session/return-page/key/v1";
const COOKIE_CONTEXT: &[u8] = b"baukit-auth/browser-session/return-page/cookie/v1";

/// The random key of one tab: 32 bytes as base64url without padding.
pub(crate) struct ReturnKey(Zeroizing<String>);

impl ReturnKey {
    pub(crate) fn parse(value: String) -> Option<Self> {
        let value = Zeroizing::new(value);
        let well_formed = value.len() == RETURN_KEY_LENGTH
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        well_formed.then_some(Self(value))
    }

    /// Reads the key of an exchange request. A missing or malformed one is `None`.
    pub(crate) fn of_exchange(body: &[u8]) -> Option<Self> {
        let request = serde_json::from_slice::<KeyedRequest>(body).ok()?;
        Self::parse(request.return_key)
    }

    fn cipher(&self) -> Result<LessSafeKey, SealError> {
        let secret = Salt::new(HKDF_SHA256, &[]).extract(self.0.as_bytes());
        let info = [KEY_CONTEXT];
        let key = secret
            .expand(&info, &AES_256_GCM)
            .map_err(|_| SealError::Cipher)?;
        Ok(LessSafeKey::new(UnboundKey::from(key)))
    }
}

/// A local address with a one-time code.
pub(crate) struct HeldRoute(Zeroizing<String>);

impl HeldRoute {
    fn parse(value: String) -> Option<Self> {
        let value = Zeroizing::new(value);
        let local = value
            .strip_prefix('/')
            .is_some_and(|rest| !rest.starts_with(['/', '\\']));
        let plain = !value.contains(|letter: char| letter == '#' || letter.is_control());
        (local && plain && value.len() <= MAX_ROUTE_BYTES).then_some(Self(value))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyedRequest {
    return_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoldBody {
    return_key: String,
    route: String,
}

/// The page that a tab asks the server to hold.
pub(crate) struct HoldRequest {
    key: ReturnKey,
    route: HeldRoute,
}

impl HoldRequest {
    pub(crate) fn parse(body: &[u8]) -> Result<Self, InvalidHold> {
        let body = serde_json::from_slice::<HoldBody>(body).map_err(|_| InvalidHold::Body)?;
        let key = ReturnKey::parse(body.return_key);
        let route = HeldRoute::parse(body.route);
        Ok(Self {
            key: key.ok_or(InvalidHold::Key)?,
            route: route.ok_or(InvalidHold::Route)?,
        })
    }
}

/// Why a hold request is refused, without its content.
#[derive(Clone, Copy)]
pub(crate) enum InvalidHold {
    Body,
    Key,
    Route,
}

impl InvalidHold {
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::Body => "The request body is invalid.",
            Self::Key => "The return key is invalid.",
            Self::Route => "The route is not a local address of at most 1024 bytes.",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SealError {
    #[error("system random source failed")]
    Random,
    #[error("the return page could not be encrypted")]
    Cipher,
    #[error("the return cookie could not be built")]
    Header,
}

/// What the return cookie of a request holds for one key.
pub(crate) enum ReturnPage {
    /// No cookie, or one that this key does not open. It can belong to another tab.
    Foreign,
    Expired,
    Held(HeldRoute),
}

/// Writes and reads the return cookie.
pub(crate) struct ReturnPages {
    cookie: CookieSettings,
    random: SystemRandom,
}

impl ReturnPages {
    pub(crate) fn new(cookie: CookieSettings) -> Self {
        Self {
            cookie,
            random: SystemRandom::new(),
        }
    }

    pub(crate) fn hold(
        &self,
        request: &HoldRequest,
        now: Timestamp,
    ) -> Result<HeaderValue, SealError> {
        let value = self.seal(request, now)?;
        self.cookie
            .header(&value, u64::from(LIFETIME_SECONDS))
            .ok_or(SealError::Header)
    }

    pub(crate) fn find(&self, headers: &HeaderMap, key: &ReturnKey, now: Timestamp) -> ReturnPage {
        self.cookie
            .value(headers)
            .and_then(|value| self.open(value, key, now))
            .unwrap_or(ReturnPage::Foreign)
    }

    pub(crate) fn clear(&self) -> Option<HeaderValue> {
        self.cookie.clear()
    }

    pub(crate) fn seal(&self, request: &HoldRequest, now: Timestamp) -> Result<String, SealError> {
        let lifetime = i64::from(LIFETIME_SECONDS) * MILLISECONDS_PER_SECOND;
        let expires_at = now.as_millisecond().saturating_add(lifetime);
        let route = request.route.as_str().as_bytes();
        let mut text = Zeroizing::new(Vec::with_capacity(
            size_of::<i64>() + route.len() + AES_256_GCM.tag_len(),
        ));
        text.extend_from_slice(&expires_at.to_be_bytes());
        text.extend_from_slice(route);

        let mut nonce = [0_u8; NONCE_LEN];
        self.random
            .fill(&mut nonce)
            .map_err(|_| SealError::Random)?;
        request
            .key
            .cipher()?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                self.associated_data(),
                &mut *text,
            )
            .map_err(|_| SealError::Cipher)?;

        let mut packed = vec![FORMAT_VERSION];
        packed.extend_from_slice(&nonce);
        packed.extend_from_slice(&text);
        Ok(URL_SAFE_NO_PAD.encode(packed))
    }

    pub(crate) fn open(&self, value: &str, key: &ReturnKey, now: Timestamp) -> Option<ReturnPage> {
        let packed = URL_SAFE_NO_PAD.decode(value).ok()?;
        let (&version, sealed) = packed.split_first()?;
        if version != FORMAT_VERSION {
            return None;
        }
        let (&nonce, sealed) = sealed.split_first_chunk::<NONCE_LEN>()?;
        let mut sealed = Zeroizing::new(sealed.to_vec());
        let text = key
            .cipher()
            .ok()?
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                self.associated_data(),
                sealed.as_mut_slice(),
            )
            .ok()?;
        decode(text, now)
    }

    fn associated_data(&self) -> Aad<Vec<u8>> {
        let mut data = COOKIE_CONTEXT.to_vec();
        data.push(FORMAT_VERSION);
        data.extend_from_slice(self.cookie.name().as_bytes());
        Aad::from(data)
    }
}

/// Reads the decrypted text of a cookie: the expiry in epoch milliseconds, then the route.
pub(crate) fn decode(text: &[u8], now: Timestamp) -> Option<ReturnPage> {
    let (&expires_at, route) = text.split_first_chunk()?;
    if now.as_millisecond() >= i64::from_be_bytes(expires_at) {
        return Some(ReturnPage::Expired);
    }
    let route = std::str::from_utf8(route).ok()?;
    HeldRoute::parse(route.to_owned()).map(ReturnPage::Held)
}

#[cfg(test)]
#[path = "return_page_seal_tests.rs"]
mod tests;
