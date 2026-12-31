#![no_main]

//! The cookie that holds a page with a one-time code during the sign-in.
//!
//! A held page opens unchanged with its key and never with a changed cookie. Text that the server
//! did not seal opens nothing, and the reader of the decrypted text returns only local addresses.

use baukit_auth::browser_session::fuzzing::{
    decode_return_page, open_return_page, seal_return_page,
};
use jiff::Timestamp;
use libfuzzer_sys::fuzz_target;

const NAME: &str = "__Host-acme-session-return";
const KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";

fuzz_target!(|data: &[u8]| {
    let now = Timestamp::UNIX_EPOCH;
    if let Some(route) = decode_return_page(data, now) {
        assert!(route.starts_with('/') && !route.starts_with("//"));
        assert!(data.ends_with(route.as_bytes()));
    }
    if let Ok(value) = std::str::from_utf8(data) {
        assert_eq!(open_return_page(NAME, value, KEY, now), None);
        assert_eq!(open_return_page(NAME, "", value, now), None);
    }

    let _ = seal_return_page(NAME, data, now);
    let Some((&position, route)) = data.split_first() else {
        return;
    };
    let route = String::from_utf8_lossy(route).into_owned();
    let request = serde_json::json!({ "returnKey": KEY, "route": &route }).to_string();
    let Some(sealed) = seal_return_page(NAME, request.as_bytes(), now) else {
        return;
    };
    assert_eq!(open_return_page(NAME, &sealed, KEY, now), Some(route));
    let mut changed = sealed.into_bytes();
    let index = usize::from(position) % changed.len();
    changed[index] = if changed[index] == b'A' { b'B' } else { b'A' };
    let changed = String::from_utf8(changed).expect("base64url is ASCII");
    assert_eq!(open_return_page(NAME, &changed, KEY, now), None);
});
