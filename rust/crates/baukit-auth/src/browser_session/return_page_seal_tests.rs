use jiff::SignedDuration;
use proptest::prelude::*;

use super::*;

const COOKIE: &str = "__Host-acme-session-return";

fn pages(cookie: &str) -> ReturnPages {
    ReturnPages::new(CookieSettings::new(cookie.to_owned(), true))
}

fn return_key(text: &str) -> ReturnKey {
    ReturnKey::parse(text.to_owned()).expect("return key")
}

fn request(key_text: &str, route: &str) -> HoldRequest {
    HoldRequest {
        key: return_key(key_text),
        route: HeldRoute::parse(route.to_owned()).expect("route"),
    }
}

fn opened(pages: &ReturnPages, value: &str, key_text: &str, now: Timestamp) -> Option<String> {
    match pages.open(value, &return_key(key_text), now) {
        Some(ReturnPage::Held(route)) => Some(route.as_str().to_owned()),
        _ => None,
    }
}

fn is_refused(pages: &ReturnPages, value: &str, key_text: &str) -> bool {
    pages.open(value, &return_key(key_text), now()).is_none()
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).expect("timestamp")
}

fn keys() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_-]{43}"
}

fn routes() -> impl Strategy<Value = String> {
    "/([a-zäß?=&%\"][a-zäß/?=&%\"\\\\]{0,200})?"
}

fn repacked(value: &str, change: impl FnOnce(&mut Vec<u8>)) -> String {
    let mut packed = URL_SAFE_NO_PAD.decode(value).expect("sealed value");
    change(&mut packed);
    URL_SAFE_NO_PAD.encode(packed)
}

proptest! {
    #[test]
    fn a_sealed_page_opens_unchanged_until_it_expires(
        key in keys(),
        route in routes(),
        age in 0_i64..3_600_000,
    ) {
        let pages = pages(COOKIE);
        let value = pages.seal(&request(&key, &route), now()).expect("sealed");
        let later = now() + SignedDuration::from_millis(age);
        let page = pages.open(&value, &return_key(&key), later);
        if age < 1_800_000 {
            prop_assert_eq!(opened(&pages, &value, &key, later), Some(route));
        } else {
            prop_assert!(matches!(page, Some(ReturnPage::Expired)));
        }
    }

    #[test]
    fn another_key_or_cookie_name_does_not_open_a_page(
        key in keys(),
        other in keys(),
        route in routes(),
    ) {
        prop_assume!(key != other);
        let value = pages(COOKIE).seal(&request(&key, &route), now()).expect("sealed");
        prop_assert!(is_refused(&pages(COOKIE), &value, &other));
        prop_assert!(is_refused(&pages("__Host-other-session-return"), &value, &key));
    }

    #[test]
    fn arbitrary_text_opens_nothing(key in keys(), value in ".{0,300}") {
        prop_assert!(is_refused(&pages(COOKIE), &value, &key));
    }

    #[test]
    fn arbitrary_bytes_open_nothing(
        key in keys(),
        body in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        for packed in [body.clone(), [vec![FORMAT_VERSION], body].concat()] {
            prop_assert!(is_refused(&pages(COOKIE), &URL_SAFE_NO_PAD.encode(packed), &key));
        }
    }

    #[test]
    fn arbitrary_requests_and_decrypted_bytes_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        let _ = HoldRequest::parse(&bytes);
        let _ = ReturnKey::of_exchange(&bytes);
        if let Some(ReturnPage::Held(route)) = decode(&bytes, Timestamp::MIN) {
            prop_assert!(route.as_str().starts_with('/'));
        }
    }
}

#[test]
fn every_changed_byte_and_every_cut_is_refused() {
    let key = "k".repeat(RETURN_KEY_LENGTH);
    let pages = pages(COOKIE);
    let value = pages
        .seal(&request(&key, "/invite/abc?tab=x"), now())
        .expect("sealed");
    let length = URL_SAFE_NO_PAD.decode(&value).expect("sealed value").len();
    for index in 0..length {
        for bit in 0..u8::BITS {
            let changed = repacked(&value, |packed| packed[index] ^= 1 << bit);
            assert!(is_refused(&pages, &changed, &key), "byte {index} bit {bit}");
        }
        let cut = repacked(&value, |packed| packed.truncate(index));
        assert!(is_refused(&pages, &cut, &key), "cut at {index}");
    }
    for index in 0..value.len() {
        let mut changed = value.clone().into_bytes();
        changed[index] = if changed[index] == b'A' { b'B' } else { b'A' };
        let changed = String::from_utf8(changed).expect("ASCII");
        assert!(is_refused(&pages, &changed, &key), "letter {index}");
    }
}

#[test]
fn the_same_page_never_has_the_same_cookie_twice() {
    let pages = pages(COOKIE);
    let request = request(&"k".repeat(RETURN_KEY_LENGTH), "/invite/abc");
    let first = pages.seal(&request, now()).expect("sealed");
    assert_ne!(first, pages.seal(&request, now()).expect("sealed"));
}

#[test]
fn the_longest_page_fits_into_a_cookie() {
    let pages = pages(COOKIE);
    let route = format!("/{}", "x".repeat(MAX_ROUTE_BYTES - 1));
    let request = request(&"k".repeat(RETURN_KEY_LENGTH), &route);
    let header = pages.hold(&request, now()).expect("cookie");
    assert!(header.is_sensitive());
    assert!(header.len() < 4096, "{}", header.len());
}
