use std::time::Duration;

use baukit_credential_vault::CredentialSecrets;
use jiff::{SignedDuration, Timestamp};

use super::{
    ACCESS_TOKEN, ProviderTokens, REFRESH_TOKEN, RenewalFailure,
    grant::{Granted, TokensDigest, is_due, is_valid},
    read_token_answer,
};

const LATER: RenewalFailure = RenewalFailure::TryLater { retry_after: None };

fn start() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn after(seconds: i64) -> Timestamp {
    start() + SignedDuration::from_secs(seconds)
}

fn failure(status: u16, body: &str) -> RenewalFailure {
    match read_token_answer(status, None, body.as_bytes()) {
        Ok(_) => panic!("{status} {body} gave tokens"),
        Err(failure) => failure,
    }
}

#[test]
fn only_invalid_grant_asks_the_owner_to_connect_again() {
    for (status, body, expected) in [
        (400, r#"{"error":"invalid_grant"}"#, RenewalFailure::Refused),
        (401, r#"{"error":"invalid_grant"}"#, RenewalFailure::Refused),
        (200, r#"{"error":"invalid_grant"}"#, RenewalFailure::Refused),
        (
            200,
            r#"{"error":"invalid_client"}"#,
            RenewalFailure::Misconfigured,
        ),
        (
            200,
            r#"{"access_token":"","error":"invalid_grant"}"#,
            RenewalFailure::Refused,
        ),
        (200, r#"{"error":""}"#, RenewalFailure::Unreadable),
        (400, r#"{"error":""}"#, RenewalFailure::Misconfigured),
        (503, r#"{"error":"invalid_grant"}"#, LATER),
        (429, "", LATER),
        (408, "", LATER),
        (500, "<html>", LATER),
        (400, r#"{"error":"temporarily_unavailable"}"#, LATER),
        (
            400,
            r#"{"error":"invalid_request"}"#,
            RenewalFailure::Misconfigured,
        ),
        (
            401,
            r#"{"error":"invalid_client"}"#,
            RenewalFailure::Misconfigured,
        ),
        (403, "forbidden", RenewalFailure::Misconfigured),
        (302, "", RenewalFailure::Misconfigured),
        (200, "<html>", RenewalFailure::Unreadable),
        (200, "{}", RenewalFailure::Unreadable),
        (200, r#"{"access_token":""}"#, RenewalFailure::Unreadable),
    ] {
        assert_eq!(failure(status, body), expected, "{status} {body}");
    }
}

#[test]
fn tokens_of_a_success_count_whatever_stands_beside_them() {
    for beside in [
        r#""error":"""#,
        r#""error":"invalid_grant""#,
        r#""error":"invalid_scope""#,
        r#""error":null"#,
        r#""expires_in":true"#,
        r#""expires_in":{"seconds":3600}"#,
    ] {
        let body = format!(r#"{{"access_token":"a","refresh_token":"r",{beside}}}"#);
        let tokens = read_token_answer(200, None, body.as_bytes()).ok();
        let read = tokens
            .as_ref()
            .map(|tokens| (tokens.access.as_str(), tokens.refresh.as_deref()));
        assert_eq!(read, Some(("a", Some(&"r".to_owned()))), "{beside}");
    }
}

#[test]
fn tokens_beside_a_failure_status_do_not_count() {
    let body = r#"{"access_token":"a","refresh_token":"r","error":"invalid_grant"}"#;
    assert_eq!(failure(400, body), RenewalFailure::Refused);
}

#[test]
fn the_wait_of_the_provider_is_kept() {
    let wait = Some(Duration::from_secs(90));
    assert_eq!(
        read_token_answer(429, wait, b"").err(),
        Some(RenewalFailure::TryLater { retry_after: wait })
    );
}

#[test]
fn the_lifetime_may_be_a_number_or_text() {
    for (value, expected) in [
        ("3600", Some(3600)),
        (r#""3600""#, Some(3600)),
        ("3600.0", Some(3600)),
        ("0", None),
        ("-5", None),
        ("null", None),
        (r#""soon""#, None),
        ("1e300", None),
    ] {
        let body = format!(r#"{{"access_token":"a","expires_in":{value}}}"#);
        let tokens = read_token_answer(200, None, body.as_bytes()).ok().unwrap();
        assert_eq!(
            tokens.lifetime,
            expected.map(Duration::from_secs),
            "{value}"
        );
    }
}

fn with_lifetime(seconds: u64) -> CredentialSecrets {
    ProviderTokens::new("a")
        .with_refresh_token("r")
        .with_lifetime(Duration::from_secs(seconds))
        .into_secrets(start())
        .unwrap()
}

#[test]
fn a_short_lifetime_is_not_due_at_once() {
    for (lifetime, renew_at) in [(3600, 3300), (1200, 900), (300, 225), (60, 45), (1, 1)] {
        let secrets = with_lifetime(lifetime);
        assert!(!is_due(&secrets, after(renew_at - 1)), "{lifetime} s");
        assert!(is_due(&secrets, after(renew_at)), "{lifetime} s");
        let end = i64::try_from(lifetime).unwrap();
        assert!(is_valid(&secrets, after(end - 1)), "{lifetime} s");
        assert!(!is_valid(&secrets, after(end)), "{lifetime} s");
    }
}

#[test]
fn a_token_without_a_lifetime_is_never_due() {
    let secrets = ProviderTokens::new("a").into_secrets(start()).unwrap();
    assert!(!is_due(&secrets, after(1_000_000_000)));
    assert!(!is_valid(&secrets, start()));
}

#[test]
fn an_answer_replaces_the_times_of_the_old_token() {
    let old = with_lifetime(60);
    let new = Granted::at(after(50), ProviderTokens::new("b"))
        .onto(&old)
        .unwrap();
    assert_eq!(new.get(ACCESS_TOKEN), Some(b"b".as_slice()));
    assert_eq!(new.get(REFRESH_TOKEN), Some(b"r".as_slice()));
    assert_eq!(new.len(), 2);
}

#[test]
fn the_digest_tells_fields_apart() {
    let digest = |access: &str, refresh: &str| {
        let secrets = CredentialSecrets::new()
            .with(ACCESS_TOKEN, access)
            .and_then(|secrets| secrets.with(REFRESH_TOKEN, refresh));
        TokensDigest::of(&secrets.unwrap())
    };
    assert_eq!(digest("ab", "c"), digest("ab", "c"));
    assert_ne!(digest("ab", "c"), digest("a", "bc"));
}
