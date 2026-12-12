use std::{
    path::{Path, PathBuf},
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use http::{Request, Uri};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;
use tonic::{
    body::Body,
    transport::{Channel, Endpoint},
};
use tower::{Service, service_fn};

use crate::EgressError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PLACEHOLDER_URI: &str = "http://localhost";

/// A gRPC channel to a daemon on this host, over its unix-domain socket.
///
/// The connection cannot leave the host, so the address policy and the
/// `egress.request` span do not apply. The type only ever dials the socket path
/// it was built with, and reconnects to it when the daemon restarts. Give it to
/// a generated client or to `tonic::client::Grpc`. Cloning shares the connection.
///
/// Take the path from deployment configuration, never from a user.
#[derive(Clone, Debug)]
pub struct UnixSocketChannel(Channel);

impl UnixSocketChannel {
    /// Connects to the socket at `path`, a file path without a `unix://` prefix.
    ///
    /// # Errors
    ///
    /// Returns [`EgressError::Transport`] when nothing accepts the connection
    /// within five seconds.
    pub async fn connect(path: impl Into<PathBuf>) -> Result<Self, EgressError> {
        let path: Arc<Path> = path.into().into();
        let connector = service_fn(move |_: Uri| {
            let path = Arc::clone(&path);
            async move { UnixStream::connect(path).await.map(TokioIo::new) }
        });
        Endpoint::from_static(PLACEHOLDER_URI)
            .connect_timeout(CONNECT_TIMEOUT)
            .connect_with_connector(connector)
            .await
            .map(Self)
            .map_err(|error| EgressError::Transport(Box::new(error)))
    }
}

impl Service<Request<Body>> for UnixSocketChannel {
    type Response = <Channel as Service<Request<Body>>>::Response;
    type Error = <Channel as Service<Request<Body>>>::Error;
    type Future = <Channel as Service<Request<Body>>>::Future;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(context)
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        self.0.call(request)
    }
}
