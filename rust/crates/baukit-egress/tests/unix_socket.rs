#![cfg(all(test, unix))]
//! The gRPC channel to a local socket, against an HTTP/2 server on that socket.

use std::{convert::Infallible, error::Error, path::PathBuf};

use axum::http::{Request, Response};
use baukit_egress::{EgressError, UnixSocketChannel};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::UnixListener;
use tonic::body::Body;
use tower::{Service as _, ServiceExt as _};

type TestResult = Result<(), Box<dyn Error>>;

fn socket_path(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().join("daemon.sock")
}

#[tokio::test]
async fn a_channel_reaches_the_daemon_behind_the_socket() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = socket_path(&directory);
    let listener = UnixListener::bind(&path)?;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let echo_path = hyper::service::service_fn(async |request: Request<_>| {
            let _: &hyper::body::Incoming = request.body();
            let answer = Response::builder()
                .header("x-path", request.uri().path())
                .body(Body::empty())
                .expect("response");
            Ok::<_, Infallible>(answer)
        });
        hyper::server::conn::http2::Builder::new(TokioExecutor::new())
            .serve_connection(TokioIo::new(stream), echo_path)
            .await
    });

    let mut channel = UnixSocketChannel::connect(path).await?;
    let request = Request::post("/events.Sensor/GetEvents").body(Body::empty())?;
    let response = channel.ready().await?.call(request).await?;

    assert_eq!(response.headers()["x-path"], "/events.Sensor/GetEvents");
    tonic::client::Grpc::new(channel).ready().await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_missing_socket_is_a_retryable_transport_error() -> TestResult {
    let directory = tempfile::tempdir()?;
    let error = UnixSocketChannel::connect(socket_path(&directory))
        .await
        .expect_err("nothing listens");
    assert!(matches!(error, EgressError::Transport(_)), "{error:?}");
    assert!(error.is_retryable());
    Ok(())
}
