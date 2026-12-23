use std::{sync::Arc, time::Duration};

use baukit_egress::{
    AddressPolicy, AllowedEndpoint, DestinationRejection, EgressError, EgressOptions,
    EgressTransport, GuardedGrpcChannel, HostAllowlist, StaticResolver, UnrecordedReason,
};
use baukit_test::RefusingPort;
use tonic::{Code, Status};

use super::support::{
    Channel, ECHO, HOST, LOOPBACK, METADATA, RebindingResolver, Server, channel, egress_error,
    loopback, unary, url,
};

const RECONNECT_LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn unary_calls_share_one_connection() {
    let server = Server::plain().await;
    let channel = server.channel(loopback());

    for message in ["first", "second"] {
        let answer = unary(&channel, ECHO, message).await.expect("the echo");
        assert_eq!(answer, message.as_bytes());
    }
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn a_channel_builds_while_the_server_is_down_and_connects_later() {
    let closed = RefusingPort::new().expect("a free port");
    let channel = channel(url(&format!("http://{HOST}:{}", closed.port())), loopback());

    let down = unary(&channel, ECHO, "x")
        .await
        .expect_err("nothing listens");

    assert_eq!(down.code(), Code::Unavailable);
    assert!(
        matches!(egress_error(&down), Some(EgressError::Transport(_))),
        "{down:?}"
    );
    let server = Server::plain().await;
    let resolver = Arc::new(StaticResolver::new().with_host(HOST, [LOOPBACK]));
    let channel = GuardedGrpcChannel::with_resolver("ingest", server.url(), resolver, loopback())
        .expect("channel");
    assert_eq!(server.connections(), 0);
    unary(&channel, ECHO, "x").await.expect("the server is up");
}

async fn error_once_the_closed_connection_is_gone(channel: &Channel<RebindingResolver>) -> Status {
    loop {
        let error = unary(channel, ECHO, "x")
            .await
            .expect_err("the name now points at the metadata service");
        if !matches!(egress_error(&error), Some(EgressError::Transport(_))) {
            return error;
        }
    }
}

#[tokio::test]
async fn a_rebound_name_fails_the_reconnect() {
    let server = Server::plain().await;
    let channel = GuardedGrpcChannel::with_resolver(
        "ingest",
        server.url(),
        RebindingResolver::default(),
        loopback(),
    )
    .expect("channel");
    unary(&channel, ECHO, "x").await.expect("the first address");

    server.drop_connections().await;
    let error = tokio::time::timeout(
        RECONNECT_LIMIT,
        error_once_the_closed_connection_is_gone(&channel),
    )
    .await
    .expect("a call that opens a new connection");

    assert_eq!(error.code(), Code::FailedPrecondition, "{error:?}");
    assert!(
        matches!(
            egress_error(&error),
            Some(EgressError::BlockedAddress | EgressError::Destination(_))
        ),
        "{error:?}"
    );
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn a_blocked_address_never_reaches_the_server() {
    let server = Server::plain().await;
    let https = server.tls_url(HOST);
    let literal = server.tls_url("127.0.0.1");
    let mixed = Arc::new(StaticResolver::new().with_host(HOST, [LOOPBACK, METADATA]));
    let mixed = GuardedGrpcChannel::with_resolver("ingest", server.url(), mixed, loopback())
        .expect("channel");

    for channel in [
        channel(https, EgressOptions::default()),
        channel(literal, EgressOptions::default()),
        mixed,
    ] {
        let error = unary(&channel, ECHO, "x").await.expect_err("blocked");
        assert!(
            matches!(
                egress_error(&error),
                Some(EgressError::BlockedAddress | EgressError::Destination(_))
            ),
            "{error:?}"
        );
    }
    assert_eq!(server.connections(), 0);
}

async fn rejection(channel: &Channel) -> DestinationRejection {
    let error = unary(channel, ECHO, "x").await.expect_err("refused");
    assert_eq!(error.code(), Code::FailedPrecondition);
    match egress_error(&error) {
        Some(EgressError::Destination(rejection)) => *rejection,
        other => panic!("expected a refused destination: {other:?}"),
    }
}

#[tokio::test]
async fn a_refused_url_never_reaches_the_server() {
    let server = Server::plain().await;
    let listed =
        loopback().with_host_allowlist(HostAllowlist::parse("other.test").expect("allowlist"));
    assert_eq!(
        rejection(&server.channel(listed)).await,
        DestinationRejection::Host
    );
    assert_eq!(
        rejection(&server.channel(EgressOptions::default())).await,
        DestinationRejection::Scheme
    );
    let credentials = url(&format!("http://user:pass@{HOST}:{}", server.port));
    assert_eq!(
        rejection(&channel(credentials, loopback())).await,
        DestinationRejection::Credentials
    );
    assert_eq!(server.connections(), 0);
}

#[tokio::test]
async fn one_configured_endpoint_takes_plain_http_and_no_other_port() {
    let server = Server::plain().await;
    let other = Server::plain().await;
    let endpoint = AllowedEndpoint::from_url(&server.url()).expect("endpoint");
    let options = EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint));

    unary(&server.channel(options.clone()), ECHO, "x")
        .await
        .expect("the configured endpoint");
    assert_eq!(
        rejection(&other.channel(options)).await,
        DestinationRejection::Endpoint
    );
    assert_eq!(other.connections(), 0);
}

#[tokio::test]
async fn a_client_origin_cannot_redirect_the_channel() {
    let server = Server::plain().await;
    let channel = server.channel(loopback());
    let origin = "http://elsewhere.test:1/prefix".parse().expect("origin");
    let mut client = tonic::client::Grpc::with_origin(channel, origin);
    client.ready().await.expect("ready");
    let path = tonic::codegen::http::uri::PathAndQuery::from_static(ECHO);
    let request = tonic::Request::new(b"x".to_vec());

    let error = client
        .unary(request, path, super::support::Bytes)
        .await
        .expect_err("the server has no such path");

    assert_eq!(error.code(), Code::Unimplemented);
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn a_cassette_refuses_every_call() {
    let server = Server::plain().await;
    let channel = server
        .channel(loopback())
        .with_transport(EgressTransport::Cassette(
            baukit_egress::CassetteTransport::default(),
        ));

    for channel in [channel.streaming(), channel] {
        let error = unary(&channel, ECHO, "x").await.expect_err("no recording");
        assert!(
            matches!(
                egress_error(&error),
                Some(EgressError::Unrecorded {
                    reason: UnrecordedReason::Grpc,
                    ..
                })
            ),
            "{error:?}"
        );
    }
    assert_eq!(server.connections(), 0);
}
