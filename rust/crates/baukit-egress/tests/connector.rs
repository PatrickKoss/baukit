#![cfg(test)]
//! Tunnels opened by [`GuardedConnector`] against local listeners.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::http::Method;
use baukit_egress::{
    AddressPolicy, CassetteTransport, DestinationRejection, EgressError, EgressOptions,
    EgressTransport, GuardedConnector, HostAllowlist, ResolveError, Resolver, UnrecordedReason,
};
use baukit_resilience::deadline::{self, Deadline};
use baukit_test::RefusingPort;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
};
use url::Url;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SECOND_LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
const METADATA: IpAddr = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
const HOST: &str = "registry.test";
const SHORT: Duration = Duration::from_millis(400);
const HANG: Duration = Duration::from_secs(20);

/// Answers the first lookup with `first` and every later one with the metadata address.
struct RebindingResolver {
    first: Vec<IpAddr>,
    lookups: AtomicUsize,
}

impl RebindingResolver {
    fn new(first: impl IntoIterator<Item = IpAddr>) -> Arc<Self> {
        Arc::new(Self {
            first: first.into_iter().collect(),
            lookups: AtomicUsize::new(0),
        })
    }

    fn lookups(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }
}

impl Resolver for RebindingResolver {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        Ok(match self.lookups.fetch_add(1, Ordering::SeqCst) {
            0 => self.first.clone(),
            _ => vec![METADATA],
        })
    }
}

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    (listener, port)
}

async fn assert_no_connection(listener: &TcpListener) {
    let accepted = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
    assert!(accepted.is_err(), "a connection arrived: {accepted:?}");
}

fn tunnel_url(host: &str, port: u16) -> Url {
    Url::parse(&format!("https://{host}:{port}/")).expect("test URL should parse")
}

fn listed(host: &str) -> EgressOptions {
    EgressOptions::default().with_host_allowlist(HostAllowlist::parse(host).expect("allowlist"))
}

fn connector(
    resolver: &Arc<RebindingResolver>,
    options: EgressOptions,
) -> GuardedConnector<Arc<RebindingResolver>> {
    GuardedConnector::with_resolver("registry", Arc::clone(resolver), options)
        .expect("connector should build")
}

#[tokio::test]
async fn a_host_off_the_allowlist_fails_before_the_lookup() {
    let (listener, port) = listen().await;
    let resolver = RebindingResolver::new([LOOPBACK]);
    let options = listed("other.test").with_policy(AddressPolicy::AllowLoopback);

    let error = connector(&resolver, options)
        .connect_tunnel(&tunnel_url(HOST, port))
        .await
        .expect_err("the host is not listed");

    assert!(
        matches!(error, EgressError::Destination(DestinationRejection::Host)),
        "{error:?}"
    );
    assert_eq!(resolver.lookups(), 0);
    assert_no_connection(&listener).await;
}

#[tokio::test]
async fn an_internal_address_behind_an_allowed_name_is_never_dialed() {
    let (listener, port) = listen().await;
    let public = IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14));
    for answers in [vec![LOOPBACK], vec![LOOPBACK, public]] {
        let resolver = RebindingResolver::new(answers);

        let error = connector(&resolver, listed(HOST))
            .connect_tunnel(&tunnel_url(HOST, port))
            .await
            .expect_err("an internal answer should be blocked");

        assert!(matches!(error, EgressError::BlockedAddress), "{error:?}");
    }
    let literal = connector(&RebindingResolver::new([]), EgressOptions::default())
        .connect_tunnel(&tunnel_url("127.0.0.1", port))
        .await
        .expect_err("an internal literal should be blocked");
    assert!(
        matches!(literal, EgressError::BlockedAddress),
        "{literal:?}"
    );
    assert_no_connection(&listener).await;
}

#[tokio::test]
async fn an_allowed_tunnel_carries_bytes_both_ways_over_the_checked_address() {
    let (listener, port) = listen().await;
    let resolver = RebindingResolver::new([LOOPBACK]);
    let options = listed(HOST).with_policy(AddressPolicy::AllowLoopback);

    let mut tunnel = connector(&resolver, options)
        .connect_tunnel(&tunnel_url(HOST, port))
        .await
        .expect("the host is allowed");
    let (mut server, _) = listener.accept().await.expect("accept");

    assert_eq!(
        tunnel.peer_addr().expect("peer"),
        SocketAddr::new(LOOPBACK, port)
    );
    assert_eq!(resolver.lookups(), 1, "the checked answer is the one used");
    let mut received = [0; 4];
    tunnel.write_all(b"ping").await.expect("write");
    server.read_exact(&mut received).await.expect("read");
    assert_eq!(
        &received, b"ping",
        "the connector sends nothing of its own first"
    );
    server.write_all(b"pong").await.expect("write");
    tunnel.read_exact(&mut received).await.expect("read");
    assert_eq!(&received, b"pong");
}

/// Listens on `address` with a full accept queue, so the kernel drops further `SYN`s.
async fn unresponsive_listener(address: IpAddr) -> (TcpListener, u16, Vec<TcpStream>) {
    let socket = TcpSocket::new_v4().expect("socket");
    socket.bind(SocketAddr::new(address, 0)).expect("bind");
    let listener = socket.listen(1).expect("listen");
    let target = listener.local_addr().expect("address");
    let mut queued = Vec::new();
    while let Ok(stream) =
        tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(target)).await
    {
        queued.push(stream.expect("the queue accepts until it is full"));
    }
    (listener, target.port(), queued)
}

#[tokio::test]
async fn an_unresponsive_destination_hits_the_connect_timeout() {
    let (_listener, port, _queued) = unresponsive_listener(LOOPBACK).await;
    let resolver = RebindingResolver::new([LOOPBACK]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_request_timeout(HANG * 2)
        .expect("timeout")
        .with_connect_timeout(SHORT)
        .expect("timeout");

    let url = tunnel_url(HOST, port);
    let connector = connector(&resolver, options);
    let error = tokio::time::timeout(HANG, connector.connect_tunnel(&url))
        .await
        .expect("the connect timeout ends the call")
        .expect_err("nobody answers");

    assert!(matches!(error, EgressError::Timeout), "{error:?}");
}

#[tokio::test]
async fn an_unresponsive_address_leaves_time_for_the_next_one() {
    let (_unresponsive, port, _queued) = unresponsive_listener(LOOPBACK).await;
    let _listener = TcpListener::bind((SECOND_LOOPBACK, port))
        .await
        .expect("bind");
    let resolver = RebindingResolver::new([LOOPBACK, SECOND_LOOPBACK]);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_connect_timeout(SHORT)
        .expect("timeout");

    let tunnel = connector(&resolver, options)
        .connect_tunnel(&tunnel_url(HOST, port))
        .await
        .expect("the second address answers");

    assert_eq!(tunnel.peer_addr().expect("peer").ip(), SECOND_LOOPBACK);
}

#[tokio::test]
async fn an_expired_caller_deadline_stops_the_tunnel_before_the_lookup() {
    let resolver = RebindingResolver::new([LOOPBACK]);
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    let expired = Deadline::at(std::time::Instant::now());

    let url = tunnel_url(HOST, 443);
    let connector = connector(&resolver, options);
    let error = deadline::scope(expired, connector.connect_tunnel(&url))
        .await
        .expect_err("no time is left");

    assert!(matches!(error, EgressError::Timeout), "{error:?}");
    assert_eq!(resolver.lookups(), 0);
}

#[tokio::test]
async fn a_cassette_refuses_the_tunnel_without_a_lookup_or_connection() {
    let (listener, port) = listen().await;
    let resolver = RebindingResolver::new([LOOPBACK]);
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    let replaying = connector(&resolver, options)
        .with_transport(EgressTransport::Cassette(CassetteTransport::default()));

    let error = replaying
        .connect_tunnel(&tunnel_url(HOST, port))
        .await
        .expect_err("a cassette holds no raw bytes");

    assert!(
        matches!(
            &error,
            EgressError::Unrecorded { method, reason: UnrecordedReason::Tunnel }
                if *method == Method::CONNECT
        ),
        "{error:?}"
    );
    assert!(!error.is_retryable());
    assert_eq!(resolver.lookups(), 0);
    assert_no_connection(&listener).await;
}

fn outcomes(recorder: &DebuggingRecorder) -> Vec<(String, String, u64)> {
    let mut outcomes: Vec<_> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, value)| {
            let label = |name: &str| {
                key.key()
                    .labels()
                    .find(|label| label.key() == name)
                    .map(|label| label.value().to_owned())
            };
            match value {
                DebugValue::Counter(count) if key.key().name() == "egress_requests_total" => {
                    Some((label("status")?, label("outcome")?, count))
                }
                _ => None,
            }
        })
        .collect();
    outcomes.sort();
    outcomes
}

#[tokio::test]
async fn refused_tunnels_open_the_circuit_and_count_as_requests() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (_listener, open_port) = listen().await;
    let closed = RefusingPort::new().expect("a free port");
    let resolver = Arc::new(baukit_egress::StaticResolver::new().with_host(HOST, [LOOPBACK]));
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    let connector =
        GuardedConnector::with_resolver("registry", resolver, options).expect("connector");

    connector
        .connect_tunnel(&tunnel_url(HOST, open_port))
        .await
        .expect("the open port accepts");
    for _ in 0..10 {
        let error = connector
            .connect_tunnel(&tunnel_url(HOST, closed.port()))
            .await
            .expect_err("the port is closed");
        assert!(matches!(error, EgressError::Transport(_)), "{error:?}");
    }
    let error = connector
        .connect_tunnel(&tunnel_url(HOST, closed.port()))
        .await
        .expect_err("the circuit is open");

    assert!(
        matches!(error, EgressError::CircuitOpen { .. }),
        "{error:?}"
    );
    let count = |outcome: &str, calls| ("none".to_owned(), outcome.to_owned(), calls);
    assert_eq!(
        outcomes(&recorder),
        [
            count("circuit_open", 1),
            count("success", 1),
            count("unavailable", 10)
        ]
    );
}
