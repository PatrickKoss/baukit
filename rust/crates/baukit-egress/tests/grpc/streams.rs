use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use baukit_egress::EgressOptions;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::mpsc,
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Code, Request};

use crate::support::{
    ECHO, HANG, HOST, LATE_STATUS, LOOPBACK, QUIET, SHORT, Server, channel, code, loopback, stream,
    stream_request, unary, url,
};

fn impatient() -> EgressOptions {
    loopback().with_request_timeout(SHORT).expect("timeout")
}

#[tokio::test]
async fn a_bidirectional_stream_outlives_the_request_timeout() {
    let server = Server::plain().await;
    let channel = server.channel(impatient()).streaming();
    let (requests, receiver) = mpsc::channel(1);
    let mut answers = stream(&channel, ECHO, ReceiverStream::new(receiver))
        .await
        .expect("the stream opens");

    for message in 0..4_u8 {
        requests.send(vec![message]).await.expect("still open");
        assert_eq!(
            answers.message().await.expect("still open"),
            Some(vec![message])
        );
        tokio::time::sleep(SHORT / 2).await;
    }

    drop(requests);
    assert_eq!(answers.message().await.expect("a clean end"), None);
}

#[tokio::test]
async fn a_quiet_server_stream_outlives_the_request_timeout() {
    let server = Server::plain().await;
    let channel = server.channel(impatient()).streaming();
    let mut answers = stream(&channel, QUIET, tokio_stream::empty())
        .await
        .expect("the stream opens");
    tokio::time::timeout(SHORT * 2, answers.message())
        .await
        .expect_err("the stream stays open");
}

#[tokio::test]
async fn a_bounded_channel_ends_the_same_stream() {
    let server = Server::plain().await;
    let mut answers = stream(&server.channel(impatient()), QUIET, tokio_stream::empty())
        .await
        .expect("the stream opens");
    let error = answers.message().await.expect_err("the request timeout");
    assert_eq!(error.code(), Code::DeadlineExceeded);
}

#[tokio::test]
async fn a_stream_is_bounded_by_the_wait_for_headers_and_its_own_timeout() {
    let server = Server::plain().await;
    let error = stream(
        &server.channel(impatient()).streaming(),
        HANG,
        tokio_stream::empty(),
    )
    .await
    .expect_err("no headers");
    assert_eq!(error.code(), Code::DeadlineExceeded);

    let mut request = Request::new(tokio_stream::empty());
    request.set_timeout(SHORT);
    let channel = server.channel(loopback()).streaming();
    let mut answers = stream_request(&channel, QUIET, request)
        .await
        .expect("the stream opens");
    let error = answers.message().await.expect_err("its own timeout");
    assert_eq!(error.code(), Code::DeadlineExceeded);
}

#[tokio::test]
async fn open_streams_leave_the_slots_of_other_calls_free() {
    let server = Server::plain().await;
    let channel = server.channel(loopback().with_max_in_flight(1).expect("limit"));
    let streams = channel.streaming();
    let _open = stream(&streams, QUIET, tokio_stream::empty())
        .await
        .expect("the stream opens");

    unary(&channel, ECHO, "x").await.expect("its own slot");
    unary(&channel.streaming(), ECHO, "x")
        .await
        .expect_err("streams share their cap");
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn streams_and_other_calls_share_one_circuit() {
    let server = Server::plain().await;
    let channel = server.channel(loopback());
    for _ in 0..10 {
        let failing = tokio_stream::iter([code(Code::Unavailable)]);
        let mut answers = stream(&channel.streaming(), LATE_STATUS, failing)
            .await
            .expect("the stream opens");
        answers.message().await.expect_err("unavailable");
    }
    let calls = server.calls().len();
    let error = unary(&channel, ECHO, "x").await.expect_err("open");
    assert_eq!(error.code(), Code::Unavailable);
    assert_eq!(server.calls().len(), calls, "nothing was sent");
}

async fn forward(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, cut: Arc<AtomicBool>) {
    let mut buffer = [0; 4096];
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        if !cut.load(Ordering::SeqCst) && to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
    }
}

/// Forwards one connection to `port` until `cut` is set, then swallows every byte.
async fn relay(port: u16, cut: Arc<AtomicBool>) -> u16 {
    let listener = TcpListener::bind((LOOPBACK, 0)).await.expect("bind");
    let relay_port = listener.local_addr().expect("address").port();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.expect("accept");
        let server = TcpStream::connect((LOOPBACK, port)).await.expect("connect");
        let (from_client, to_client) = client.into_split();
        let (from_server, to_server) = server.into_split();
        tokio::spawn(forward(from_client, to_server, Arc::clone(&cut)));
        forward(from_server, to_client, cut).await;
    });
    relay_port
}

#[tokio::test]
async fn a_ping_ends_a_stream_whose_connection_went_silent() {
    let server = Server::plain().await;
    let cut = Arc::new(AtomicBool::new(false));
    let port = relay(server.port, Arc::clone(&cut)).await;
    let channel = channel(url(&format!("http://{HOST}:{port}")), loopback()).streaming();
    let mut answers = stream(&channel, QUIET, tokio_stream::empty())
        .await
        .expect("the stream opens");
    cut.store(true, Ordering::SeqCst);

    tokio::time::pause();
    let ten_minutes = async {
        for _ in 0..600 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let error = tokio::select! {
        answer = answers.message() => answer.expect_err("the connection is dead"),
        () = ten_minutes => panic!("no ping found the dead connection"),
    };

    assert_eq!(error.code(), Code::Unavailable, "{error:?}");
}
