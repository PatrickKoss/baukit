use std::{io, sync::Arc};

use axum::Router;
use rustls::ServerConfig;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tokio_util::sync::CancellationToken;

use crate::{
    ServerOptions,
    server::{Transport, serve_transport},
};

/// Serves `router` over TLS on `listener` until `shutdown` is cancelled.
///
/// Use it only where the process itself must speak HTTPS, such as a fake provider whose clients
/// refuse plain HTTP. Behind an ingress that terminates TLS, use [`serve`](crate::serve).
///
/// Requests, [`ServerOptions`] and draining behave as in [`serve`](crate::serve). The TLS
/// handshake adds these rules:
///
/// - It may take [`ServerOptions::header_read_timeout`], after which the connection closes. The
///   timeout for the first request head starts after the handshake.
/// - It counts against [`ServerOptions::max_connections`] and does not delay other clients.
/// - Shutdown ends a pending handshake at once instead of draining it.
/// - A failed handshake closes that connection and is logged at `trace`.
///
/// `tls` decides the certificates, client authentication, protocol versions and crypto provider.
/// Build it with [`ServerConfig::builder_with_provider`]: [`ServerConfig::builder`] panics when
/// the dependency graph enables both `ring` and `aws_lc_rs` and the process installed neither.
///
/// Clients choose HTTP/2 only if `tls.alpn_protocols` contains `h2`, and rustls offers no protocol
/// by default. For HTTP/2 with a fallback, set it to `[b"h2".to_vec(), b"http/1.1".to_vec()]`.
/// ALPN is an offer, not a filter: a client that sends HTTP/2 without negotiating it is still served.
///
/// # Errors
///
/// Never fails today; the `io::Result` matches [`serve`](crate::serve).
pub async fn serve_tls(
    listener: TcpListener,
    router: Router,
    tls: Arc<ServerConfig>,
    options: ServerOptions,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let transport = Tls(TlsAcceptor::from(tls));
    serve_transport(listener, router, transport, options, shutdown).await
}

#[derive(Clone)]
struct Tls(TlsAcceptor);

impl Transport for Tls {
    type Stream = TlsStream<TcpStream>;

    async fn open(
        self,
        socket: TcpStream,
        options: ServerOptions,
        shutdown: &CancellationToken,
    ) -> Option<Self::Stream> {
        let handshake = timeout(options.header_read_timeout(), self.0.accept(socket));
        let outcome = tokio::select! {
            () = shutdown.cancelled() => return None,
            outcome = handshake => outcome,
        };
        match outcome {
            Ok(Ok(stream)) => Some(stream),
            Ok(Err(error)) => {
                tracing::trace!(%error, "TLS handshake failed");
                None
            }
            Err(_) => {
                tracing::trace!("TLS handshake timed out");
                None
            }
        }
    }
}
