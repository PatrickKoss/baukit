#![cfg(test)]
//! The host allowlist that backs data-residency profiles such as EU-only egress.

use std::{
    env,
    net::{IpAddr, Ipv4Addr},
    process::Command,
};

use baukit_egress::{
    ALLOWED_HOSTS_ENV, AddressPolicy, DestinationRejection, EgressError, EgressOptions,
    EgressRequest, GuardedClient, HostAllowlist, HostAllowlistError, StaticResolver,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;

/// Holds the EU-only profile that products copy into their deployment.
const GUIDE: &str = include_str!("../../../../docs/guide/tr-03161.md");
const CHILD: &str = "BAUKIT_EGRESS_ALLOWLIST_CHILD";

fn url(value: &str) -> Url {
    Url::parse(value).expect("test URL should parse")
}

fn eu_profile_text() -> &'static str {
    GUIDE
        .lines()
        .find_map(|line| line.strip_prefix("BAUKIT_EGRESS_ALLOWED_HOSTS="))
        .expect("the guide should show the EU profile")
        .trim_matches('"')
}

fn eu_profile() -> HostAllowlist {
    eu_profile_text().parse().expect("EU profile should parse")
}

/// Runs `test` again in a child process with the deployment allowlist set.
fn run_with_allowed_hosts(test: &str, hosts: &str) {
    let output = Command::new(env::current_exe().expect("test executable"))
        .args(["--exact", &format!("host_allowlist::{test}")])
        .env(CHILD, "1")
        .env(ALLOWED_HOSTS_ENV, hosts)
        .output()
        .expect("child test should run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
}

#[tokio::test]
async fn the_environment_profile_binds_clients_that_set_no_allowlist() {
    if env::var_os(CHILD).is_none() {
        run_with_allowed_hosts(
            "the_environment_profile_binds_clients_that_set_no_allowlist",
            eu_profile_text(),
        );
        return;
    }
    let client =
        GuardedClient::with_resolver("analytics", StaticResolver::new(), EgressOptions::default())
            .expect("client should build");
    let refused = client
        .execute(EgressRequest::get(url("https://us.i.posthog.com/capture")))
        .await
        .expect_err("a non-EU host must be refused");
    assert!(matches!(
        refused,
        EgressError::Destination(DestinationRejection::Host)
    ));
    let unresolved = client
        .execute(EgressRequest::get(url("https://eu.i.posthog.com/capture")))
        .await
        .expect_err("the static resolver knows no host");
    assert!(!matches!(unresolved, EgressError::Destination(_)));
}

#[test]
fn a_broken_environment_profile_stops_the_client_from_building() {
    if env::var_os(CHILD).is_none() {
        for broken in ["", "*", "https://eu.i.posthog.com"] {
            run_with_allowed_hosts(
                "a_broken_environment_profile_stops_the_client_from_building",
                broken,
            );
        }
        return;
    }
    assert!(GuardedClient::new("analytics", EgressOptions::default()).is_err());
}

#[test]
fn the_eu_profile_admits_listed_eu_hosts() {
    let allowlist = eu_profile();
    for allowed in [
        "https://eu.i.posthog.com/capture",
        "https://EU.I.POSTHOG.COM./capture",
        "https://bucket.s3.eu-central-1.amazonaws.com/object",
        "https://o1.ingest.de.sentry.io/api/1/envelope/",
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
        "https://eu.i.posthog.com.attacker.example/",
        "https://o1.ingest.us.sentry.io/",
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
        ("https://eu.i.posthog.com", HostAllowlistError::InvalidEntry),
        ("eu.i.posthog.com:443", HostAllowlistError::InvalidEntry),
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
        StaticResolver::new().with_host("eu.i.posthog.com", [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_host_allowlist(eu_profile());
    let client =
        GuardedClient::with_resolver("analytics", resolver, options).expect("client should build");

    let response = client
        .execute(EgressRequest::get(url(&format!(
            "http://eu.i.posthog.com:{port}/capture"
        ))))
        .await
        .expect("a listed host should be reached");

    assert_eq!(response.status().as_u16(), 204);
    server.await.expect("server task");
}
