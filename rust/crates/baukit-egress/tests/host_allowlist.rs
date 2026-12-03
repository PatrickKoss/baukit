#![cfg(test)]
//! The host allowlist that backs data-residency profiles such as EU-only egress.

use std::net::{IpAddr, Ipv4Addr};

use baukit_egress::{
    AddressPolicy, DestinationRejection, EgressError, EgressOptions, EgressRequest, GuardedClient,
    HostAllowlist, HostAllowlistError, StaticResolver,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;

/// The EU-only example profile from `docs/guide/tr-03161.md`.
const EU_PROFILE: &str = "api.eu.posthog.com, *.eu-central-1.amazonaws.com\n  eu.sentry.io";

fn url(value: &str) -> Url {
    Url::parse(value).expect("test URL should parse")
}

fn eu_profile() -> HostAllowlist {
    EU_PROFILE.parse().expect("EU profile should parse")
}

#[test]
fn the_eu_profile_admits_listed_eu_hosts() {
    let allowlist = eu_profile();
    for allowed in [
        "https://api.eu.posthog.com/capture",
        "https://API.EU.POSTHOG.COM./capture",
        "https://bucket.s3.eu-central-1.amazonaws.com/object",
        "https://eu.sentry.io/api/1/envelope/",
    ] {
        assert!(allowlist.permits(&url(allowed)), "{allowed} should pass");
    }
}

#[test]
fn the_eu_profile_rejects_hosts_outside_the_eu_list() {
    let allowlist = eu_profile();
    for rejected in [
        "https://us.i.posthog.com/capture",
        "https://api.posthog.com/capture",
        "https://bucket.s3.us-east-1.amazonaws.com/object",
        "https://eu-central-1.amazonaws.com/",
        "https://evil-eu-central-1.amazonaws.com/",
        "https://api.eu.posthog.com.attacker.example/",
        "https://sentry.io/",
        "https://93.184.215.14/",
        "https://[2001:db8::1]/",
    ] {
        assert!(
            !allowlist.permits(&url(rejected)),
            "{rejected} should be refused"
        );
    }
}

#[test]
fn malformed_profiles_are_refused() {
    let cases = [
        ("", HostAllowlistError::Empty),
        (" , ", HostAllowlistError::Empty),
        ("*", HostAllowlistError::WildcardTooBroad),
        ("*.eu", HostAllowlistError::WildcardTooBroad),
        (
            "https://api.eu.posthog.com",
            HostAllowlistError::InvalidEntry,
        ),
        ("api.eu.posthog.com:443", HostAllowlistError::InvalidEntry),
        ("10.0.0.1", HostAllowlistError::InvalidEntry),
        ("api.*.posthog.com", HostAllowlistError::InvalidEntry),
        ("-bad.example", HostAllowlistError::InvalidEntry),
    ];
    for (input, expected) in cases {
        assert_eq!(HostAllowlist::parse(input), Err(expected), "{input:?}");
    }
}

#[tokio::test]
async fn the_client_refuses_an_unlisted_host_before_any_lookup() {
    let resolver =
        StaticResolver::new().with_host("us.i.posthog.com", [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_host_allowlist(eu_profile());
    let client =
        GuardedClient::with_resolver("analytics", resolver, options).expect("client should build");

    let error = client
        .execute(EgressRequest::get(url("http://us.i.posthog.com/capture")))
        .await
        .expect_err("an unlisted host must be refused");

    assert!(matches!(
        error,
        EgressError::Destination(DestinationRejection::Host)
    ));
    assert_eq!(DestinationRejection::Host.code(), "host");
}

#[tokio::test]
async fn the_client_reaches_a_listed_host() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener should bind");
    let port = listener.local_addr().expect("listener address").port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("one connection");
        let mut buffer = [0_u8; 1024];
        let _read = stream.read(&mut buffer).await.expect("request bytes");
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await
            .expect("response written");
    });
    let resolver =
        StaticResolver::new().with_host("api.eu.posthog.com", [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_host_allowlist(eu_profile());
    let client =
        GuardedClient::with_resolver("analytics", resolver, options).expect("client should build");

    let response = client
        .execute(EgressRequest::get(url(&format!(
            "http://api.eu.posthog.com:{port}/capture"
        ))))
        .await
        .expect("a listed host should be reached");

    assert_eq!(response.status().as_u16(), 204);
    server.await.expect("server task");
}
