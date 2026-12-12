use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{Router, extract::ConnectInfo, routing::get};
use baukit_runtime::{ServerOptions, serve_tls};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer, ServerName},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::JoinHandle,
    time::{Instant, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const LONG_TIMEOUT: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(15);
const TIMER_SLACK: Duration = Duration::from_millis(50);
const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
const HTTP2_PREFACE_AND_EMPTY_SETTINGS: &[u8] =
    b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";
const HTTP2_SETTINGS_FRAME: u8 = 4;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Server {
    address: SocketAddr,
    client: ClientConfig,
    shutdown: CancellationToken,
    task: JoinHandle<io::Result<()>>,
}

impl Server {
    async fn start(router: Router, options: ServerOptions, alpn: &[&[u8]]) -> TestResult<Self> {
        let (server, client) = tls_configs(alpn)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(serve_tls(
            listener,
            router,
            Arc::new(server),
            options,
            shutdown.clone(),
        ));
        Ok(Self {
            address,
            client,
            shutdown,
            task,
        })
    }

    async fn connect(&self) -> TestResult<TlsStream<TcpStream>> {
        let socket = TcpStream::connect(self.address).await?;
        let connector = TlsConnector::from(Arc::new(self.client.clone()));
        Ok(connector
            .connect(ServerName::try_from("localhost")?, socket)
            .await?)
    }

    async fn get(&self) -> TestResult<String> {
        timeout(WAIT_LIMIT, async {
            let mut stream = self.connect().await?;
            stream.write_all(REQUEST).await?;
            let mut response = String::new();
            stream.read_to_string(&mut response).await?;
            Ok(response)
        })
        .await?
    }
}

fn tls_configs(alpn: &[&[u8]]) -> TestResult<(ServerConfig, ClientConfig)> {
    let issued = rcgen::generate_simple_self_signed(["localhost".to_owned()])?;
    let certificate = issued.cert.der().clone();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der()));
    let provider: Arc<CryptoProvider> = Arc::new(aws_lc_rs::default_provider());
    let alpn: Vec<Vec<u8>> = alpn.iter().map(|protocol| protocol.to_vec()).collect();

    let mut server = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)?;
    server.alpn_protocols = alpn;

    let mut roots = RootCertStore::empty();
    roots.add(certificate)?;
    let mut client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    client.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok((server, client))
}

fn patient() -> TestResult<ServerOptions> {
    Ok(ServerOptions::default().with_header_read_timeout(LONG_TIMEOUT)?)
}

fn impatient() -> TestResult<ServerOptions> {
    Ok(ServerOptions::default().with_header_read_timeout(HANDSHAKE_TIMEOUT)?)
}

async fn peer(ConnectInfo(address): ConnectInfo<SocketAddr>) -> String {
    address.to_string()
}

fn peer_router() -> Router {
    Router::new().route("/", get(peer))
}

async fn wait_for_close(socket: &mut TcpStream) -> TestResult {
    let mut received = Vec::new();
    match timeout(WAIT_LIMIT, socket.read_to_end(&mut received)).await? {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[tokio::test]
async fn a_request_over_tls_reaches_the_router_with_its_peer_address() -> TestResult {
    let server = Server::start(peer_router(), patient()?, &[]).await?;

    let mut stream = server.connect().await?;
    let client_address = stream.get_ref().0.local_addr()?;
    stream.write_all(REQUEST).await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;

    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.ends_with(&client_address.to_string()),
        "{response}"
    );
    Ok(())
}

#[tokio::test]
async fn a_silent_client_delays_nobody_and_is_closed_after_the_header_read_timeout() -> TestResult {
    let server = Server::start(peer_router(), impatient()?, &[]).await?;
    let started = Instant::now();
    let mut silent = TcpStream::connect(server.address).await?;

    let response = server.get().await?;
    let mut byte = [0_u8; 1];
    let silent_is_open = timeout(Duration::ZERO, silent.read(&mut byte))
        .await
        .is_err();

    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        silent_is_open,
        "the other client was served only after the silent one closed"
    );
    wait_for_close(&mut silent).await?;
    let elapsed = started.elapsed();
    assert!(
        elapsed + TIMER_SLACK >= HANDSHAKE_TIMEOUT,
        "closed after {elapsed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_pending_handshake_holds_its_connection_slot() -> TestResult {
    let options = impatient()?.with_max_connections(1)?;
    let server = Server::start(peer_router(), options, &[]).await?;
    let started = Instant::now();
    let _silent = TcpStream::connect(server.address).await?;

    let response = server.get().await?;

    let elapsed = started.elapsed();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        elapsed + TIMER_SLACK >= HANDSHAKE_TIMEOUT,
        "served past the cap after {elapsed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_plaintext_client_fails_without_stopping_the_server() -> TestResult {
    let server = Server::start(peer_router(), patient()?, &[]).await?;
    let mut plaintext = TcpStream::connect(server.address).await?;
    plaintext.write_all(REQUEST).await?;

    wait_for_close(&mut plaintext).await?;

    let response = server.get().await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    Ok(())
}

#[tokio::test]
async fn shutdown_drains_a_tls_request_and_drops_a_pending_handshake() -> TestResult {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let router = Router::new().route(
        "/",
        get({
            let (entered, release) = (Arc::clone(&entered), Arc::clone(&release));
            move || async move {
                entered.notify_one();
                release.notified().await;
                "drained"
            }
        }),
    );
    let server = Server::start(router, patient()?, &[]).await?;
    let mut in_flight = server.connect().await?;
    in_flight.write_all(REQUEST).await?;
    timeout(WAIT_LIMIT, entered.notified()).await?;
    let mut pending = TcpStream::connect(server.address).await?;
    tokio::time::sleep(TIMER_SLACK).await;

    server.shutdown.cancel();

    wait_for_close(&mut pending).await?;
    assert!(!server.task.is_finished(), "the request was not drained");
    release.notify_one();
    let mut response = String::new();
    in_flight.read_to_string(&mut response).await?;
    assert!(response.ends_with("drained"), "{response}");
    timeout(WAIT_LIMIT, server.task).await???;
    Ok(())
}

#[tokio::test]
async fn a_client_negotiates_http2_only_when_the_config_offers_it() -> TestResult {
    let http1 = Server::start(peer_router(), patient()?, &[]).await?;
    let http2 = Server::start(peer_router(), patient()?, &[b"h2"]).await?;

    assert_eq!(http1.connect().await?.get_ref().1.alpn_protocol(), None);

    let mut stream = http2.connect().await?;
    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
    stream.write_all(HTTP2_PREFACE_AND_EMPTY_SETTINGS).await?;
    let mut frame_header = [0_u8; 9];
    timeout(WAIT_LIMIT, stream.read_exact(&mut frame_header)).await??;
    assert_eq!(frame_header.get(3), Some(&HTTP2_SETTINGS_FRAME));
    Ok(())
}
