use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::http::{HeaderMap, Request as HttpRequest, Response as HttpResponse};
use baukit_egress::{
    AddressPolicy, EgressError, EgressOptions, GuardedGrpcChannel, ResolveError, Resolver,
    StaticResolver,
};
use bytes::{Buf as _, BufMut as _};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::ServerConfig;
use tokio::{
    net::TcpListener,
    sync::mpsc,
    task::{JoinHandle, JoinSet},
};
use tokio_rustls::TlsAcceptor;
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tonic::{
    Code, Request, Response, Status, Streaming,
    body::Body,
    codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder},
    codegen::http::uri::PathAndQuery,
};
use url::Url;

pub const HOST: &str = "ingest.test";
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
pub const METADATA: IpAddr = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
pub const SHORT: Duration = Duration::from_millis(300);

/// Echoes every message of the request.
pub const ECHO: &str = "/test.Service/Echo";
/// Answers with the status code in the message, in the response headers.
pub const STATUS: &str = "/test.Service/Status";
/// Answers with the status code in the message, in the trailers.
pub const LATE_STATUS: &str = "/test.Service/LateStatus";
/// Never answers.
pub const HANG: &str = "/test.Service/Hang";
/// Sends the response headers and nothing else.
pub const QUIET: &str = "/test.Service/Quiet";
/// Answers `503` without gRPC, as a proxy does.
pub const PROXY_DOWN: &str = "/test.Service/ProxyDown";

pub type Channel<R = Arc<StaticResolver>> = GuardedGrpcChannel<R>;
type Messages = mpsc::Sender<Result<Vec<u8>, Status>>;

#[derive(Clone, Copy, Default)]
pub struct Bytes;

impl Codec for Bytes {
    type Encode = Vec<u8>;
    type Decode = Vec<u8>;
    type Encoder = Self;
    type Decoder = Self;

    fn encoder(&mut self) -> Self {
        Self
    }

    fn decoder(&mut self) -> Self {
        Self
    }
}

impl Encoder for Bytes {
    type Item = Vec<u8>;
    type Error = Status;

    fn encode(&mut self, item: Vec<u8>, buffer: &mut EncodeBuf<'_>) -> Result<(), Status> {
        buffer.put_slice(&item);
        Ok(())
    }
}

impl Decoder for Bytes {
    type Item = Vec<u8>;
    type Error = Status;

    fn decode(&mut self, buffer: &mut DecodeBuf<'_>) -> Result<Option<Vec<u8>>, Status> {
        Ok(Some(buffer.copy_to_bytes(buffer.remaining()).to_vec()))
    }
}

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    calls: Mutex<Vec<HeaderMap>>,
}

/// A `tonic` server on loopback that counts connections and keeps request headers.
pub struct Server {
    pub port: u16,
    seen: Arc<Seen>,
    open: Arc<tokio::sync::Mutex<JoinSet<()>>>,
    accepting: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Server {
    pub async fn plain() -> Self {
        Self::start(None).await
    }

    pub async fn tls(config: ServerConfig) -> Self {
        Self::start(Some(TlsAcceptor::from(Arc::new(config)))).await
    }

    async fn start(tls: Option<TlsAcceptor>) -> Self {
        let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let seen = Arc::new(Seen::default());
        let open = Arc::new(tokio::sync::Mutex::new(JoinSet::new()));
        let accepting = tokio::spawn({
            let (seen, open) = (Arc::clone(&seen), Arc::clone(&open));
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    seen.connections.fetch_add(1, Ordering::SeqCst);
                    let (seen, tls) = (Arc::clone(&seen), tls.clone());
                    open.lock().await.spawn(async move {
                        match tls {
                            None => serve(stream, seen).await,
                            Some(tls) => {
                                if let Ok(stream) = tls.accept(stream).await {
                                    serve(stream, seen).await;
                                }
                            }
                        }
                    });
                }
            }
        });
        Self {
            port,
            seen,
            open,
            accepting,
        }
    }

    pub fn connections(&self) -> usize {
        self.seen.connections.load(Ordering::SeqCst)
    }

    pub fn calls(&self) -> Vec<HeaderMap> {
        self.seen.calls.lock().expect("calls").clone()
    }

    /// Closes every open connection and keeps accepting new ones.
    pub async fn drop_connections(&self) {
        self.open.lock().await.shutdown().await;
    }

    pub fn url(&self) -> Url {
        url(&format!("http://{HOST}:{}", self.port))
    }

    pub fn tls_url(&self, host: &str) -> Url {
        url(&format!("https://{host}:{}", self.port))
    }

    pub fn channel(&self, options: EgressOptions) -> Channel {
        channel(self.url(), options)
    }
}

async fn serve<S>(stream: S, seen: Arc<Seen>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |request: HttpRequest<Incoming>| {
        seen.calls
            .lock()
            .expect("calls")
            .push(request.headers().clone());
        answer(request)
    });
    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn answer(request: HttpRequest<Incoming>) -> Result<HttpResponse<Body>, Status> {
    let path = request.uri().path().to_owned();
    if path == PROXY_DOWN {
        let mut response = HttpResponse::new(Body::empty());
        *response.status_mut() = axum::http::StatusCode::SERVICE_UNAVAILABLE;
        return Ok(response);
    }
    let service = tower::service_fn(move |request: Request<Streaming<Vec<u8>>>| {
        let path = path.clone();
        async move { handle(&path, request.into_inner()).await }
    });
    Ok(tonic::server::Grpc::new(Bytes)
        .streaming(service, request)
        .await)
}

async fn handle(
    path: &str,
    mut requests: Streaming<Vec<u8>>,
) -> Result<Response<ReceiverStream<Result<Vec<u8>, Status>>>, Status> {
    let (messages, responses) = mpsc::channel(4);
    match path {
        ECHO => drop(tokio::spawn(echo(requests, messages))),
        STATUS => return Err(requested_status(&mut requests).await),
        LATE_STATUS => {
            let status = requested_status(&mut requests).await;
            messages.send(Err(status)).await.expect("receiver is open");
        }
        HANG => std::future::pending().await,
        QUIET => drop(tokio::spawn(async move { messages.closed().await })),
        _ => return Err(Status::unimplemented("no such method")),
    }
    Ok(Response::new(ReceiverStream::new(responses)))
}

async fn echo(mut requests: Streaming<Vec<u8>>, messages: Messages) {
    while let Ok(Some(message)) = requests.message().await {
        if messages.send(Ok(message)).await.is_err() {
            return;
        }
    }
}

async fn requested_status(requests: &mut Streaming<Vec<u8>>) -> Status {
    let message = requests.message().await.expect("request").expect("message");
    Status::new(Code::from(i32::from(message[0])), "requested")
}

pub fn code(code: Code) -> Vec<u8> {
    vec![u8::try_from(i32::from(code)).expect("a gRPC code")]
}

pub fn url(url: &str) -> Url {
    Url::parse(url).expect("test URL should parse")
}

pub fn loopback() -> EgressOptions {
    EgressOptions::default().with_policy(AddressPolicy::AllowLoopback)
}

pub fn channel(url: Url, options: EgressOptions) -> Channel {
    let resolver = Arc::new(StaticResolver::new().with_host(HOST, [LOOPBACK]));
    GuardedGrpcChannel::with_resolver("ingest", url, resolver, options).expect("channel builds")
}

pub async fn unary<R: Resolver>(
    channel: &Channel<R>,
    path: &'static str,
    message: impl Into<Vec<u8>>,
) -> Result<Vec<u8>, Status> {
    unary_request(channel, path, Request::new(message.into())).await
}

pub async fn unary_request<R: Resolver>(
    channel: &Channel<R>,
    path: &'static str,
    request: Request<Vec<u8>>,
) -> Result<Vec<u8>, Status> {
    let mut client = tonic::client::Grpc::new(channel.clone());
    client.ready().await?;
    let path = PathAndQuery::from_static(path);
    client
        .unary(request, path, Bytes)
        .await
        .map(Response::into_inner)
}

pub async fn stream<R: Resolver>(
    channel: &Channel<R>,
    path: &'static str,
    requests: impl Stream<Item = Vec<u8>> + Send + 'static,
) -> Result<Streaming<Vec<u8>>, Status> {
    stream_request(channel, path, Request::new(requests)).await
}

pub async fn stream_request<R: Resolver>(
    channel: &Channel<R>,
    path: &'static str,
    request: Request<impl Stream<Item = Vec<u8>> + Send + 'static>,
) -> Result<Streaming<Vec<u8>>, Status> {
    let mut client = tonic::client::Grpc::new(channel.clone());
    client.ready().await?;
    client
        .streaming(request, PathAndQuery::from_static(path), Bytes)
        .await
        .map(Response::into_inner)
}

/// The [`EgressError`] behind a status the channel made, if any.
pub fn egress_error(status: &Status) -> Option<&EgressError> {
    std::error::Error::source(status)?.downcast_ref()
}

/// Answers the first lookup with loopback and every later one with the metadata address.
#[derive(Default)]
pub struct RebindingResolver(AtomicUsize);

impl Resolver for RebindingResolver {
    async fn resolve(&self, _: &str) -> Result<Vec<IpAddr>, ResolveError> {
        Ok(match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => vec![LOOPBACK],
            _ => vec![METADATA],
        })
    }
}
