//! Cookie parsing hooks for the fuzz targets. Not a public API.

use axum::http::{HeaderMap, HeaderValue, header::COOKIE};

use jiff::Timestamp;

use super::{
    cookie::CookieSettings,
    crypto::SessionCredential,
    return_page::{HoldRequest, ReturnKey, ReturnPage, ReturnPages, decode},
};

/// Reads the session cookie `name` from raw `Cookie` header lines and returns
/// the re-encoded credential.
#[must_use]
pub fn read_session_cookie(name: &str, cookie_headers: &[&[u8]]) -> Option<String> {
    let mut headers = HeaderMap::new();
    for line in cookie_headers {
        headers.append(COOKIE, HeaderValue::from_bytes(line).ok()?);
    }
    CookieSettings::new(name.to_owned(), true)
        .read(&headers)
        .map(|credential| credential.encode().to_string())
}

/// Parses one cookie value and returns the re-encoded credential.
#[must_use]
pub fn parse_session_credential(value: &str) -> Option<String> {
    SessionCredential::parse(value).map(|credential| credential.encode().to_string())
}

/// Holds the page of a raw hold request in a cookie `name` and returns the value of the cookie.
#[must_use]
pub fn seal_return_page(name: &str, hold_request: &[u8], now: Timestamp) -> Option<String> {
    let request = HoldRequest::parse(hold_request).ok()?;
    return_pages(name).seal(&request, now).ok()
}

/// Opens the cookie value of a held page and returns its route while it is not expired.
#[must_use]
pub fn open_return_page(name: &str, value: &str, key: &str, now: Timestamp) -> Option<String> {
    let key = ReturnKey::parse(key.to_owned())?;
    held_route(&return_pages(name).open(value, &key, now)?)
}

/// Reads the decrypted text of a return cookie and returns its route while it is not expired.
#[must_use]
pub fn decode_return_page(text: &[u8], now: Timestamp) -> Option<String> {
    held_route(&decode(text, now)?)
}

fn return_pages(name: &str) -> ReturnPages {
    ReturnPages::new(CookieSettings::new(name.to_owned(), true))
}

fn held_route(page: &ReturnPage) -> Option<String> {
    match page {
        ReturnPage::Held(route) => Some(route.as_str().to_owned()),
        ReturnPage::Foreign | ReturnPage::Expired => None,
    }
}
