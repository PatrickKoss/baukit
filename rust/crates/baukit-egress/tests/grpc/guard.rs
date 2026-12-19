use std::time::{Duration, Instant};

use baukit_egress::{BreakerPolicy, EgressError, EgressOptions};
use baukit_resilience::deadline::{self, Deadline};
use tokio_stream::StreamExt as _;
use tonic::{Code, Request, Status};

use super::support::{
    Channel, ECHO, HANG, LATE_STATUS, PROXY_DOWN, QUIET, SHORT, STATUS, Server, code, egress_error,
    loopback, stream, unary, unary_request,
};

const FAILURES_TO_OPEN: usize = 10;

fn one_slot() -> EgressOptions {
    loopback().with_max_in_flight(1).expect("limit")
}

fn impatient() -> EgressOptions {
    loopback().with_request_timeout(SHORT).expect("timeout")
}

fn is_saturated(status: &Status) -> bool {
    matches!(egress_error(status), Some(EgressError::Saturated))
}

async fn circuit_opens_after(channel: &Channel, path: &'static str, message: Vec<u8>) -> bool {
    for _ in 0..FAILURES_TO_OPEN {
        unary(channel, path, message.clone())
            .await
            .expect_err("the call fails");
    }
    let next = unary(channel, ECHO, "x").await;
    matches!(
        next.as_ref().err().and_then(egress_error),
        Some(EgressError::CircuitOpen { .. })
    )
}

#[tokio::test]
async fn server_failures_open_the_circuit_in_headers_and_in_trailers() {
    let server = Server::plain().await;
    for path in [STATUS, LATE_STATUS] {
        for failure in [
            Code::Unavailable,
            Code::Internal,
            Code::Unknown,
            Code::DataLoss,
        ] {
            let channel = server.channel(loopback());
            assert!(
                circuit_opens_after(&channel, path, code(failure)).await,
                "{failure:?} on {path}"
            );
        }
    }
    let channel = server.channel(loopback());
    assert!(circuit_opens_after(&channel, PROXY_DOWN, Vec::new()).await);
}

#[tokio::test]
async fn client_mistakes_leave_the_circuit_closed() {
    let server = Server::plain().await;
    for path in [STATUS, LATE_STATUS] {
        for mistake in [
            Code::Cancelled,
            Code::InvalidArgument,
            Code::NotFound,
            Code::AlreadyExists,
            Code::PermissionDenied,
            Code::ResourceExhausted,
            Code::FailedPrecondition,
            Code::Aborted,
            Code::OutOfRange,
            Code::Unimplemented,
            Code::Unauthenticated,
        ] {
            let channel = server.channel(loopback());
            assert!(
                !circuit_opens_after(&channel, path, code(mistake)).await,
                "{mistake:?} on {path}"
            );
        }
    }
}

#[tokio::test]
async fn an_answer_that_is_not_grpc_maps_to_a_status() {
    let server = Server::plain().await;
    let error = unary(&server.channel(loopback()), PROXY_DOWN, "x")
        .await
        .expect_err("503");
    assert_eq!(error.code(), Code::Unavailable);
    assert!(
        matches!(egress_error(&error), Some(EgressError::Status { status, .. }) if status.as_u16() == 503),
        "{error:?}"
    );
}

#[tokio::test]
async fn the_request_timeout_ends_a_call_before_and_after_the_headers() {
    let server = Server::plain().await;
    let channel = server.channel(impatient());
    for path in [HANG, QUIET] {
        let error = unary(&channel, path, "x").await.expect_err("too slow");
        assert_eq!(error.code(), Code::DeadlineExceeded, "{path}: {error:?}");
    }
}

#[tokio::test]
async fn consecutive_timeouts_open_the_circuit() {
    let server = Server::plain().await;
    let policy = BreakerPolicy {
        consecutive_timeouts: 2,
        ..BreakerPolicy::default()
    };
    let channel = server.channel(impatient().with_circuit_breaker(policy));
    for path in [HANG, QUIET] {
        unary(&channel, path, "x").await.expect_err("too slow");
    }
    let error = unary(&channel, ECHO, "x").await.expect_err("open");
    assert!(
        matches!(egress_error(&error), Some(EgressError::CircuitOpen { .. })),
        "{error:?}"
    );
}

#[tokio::test]
async fn the_callers_deadline_and_grpc_timeout_shorten_a_call() {
    let server = Server::plain().await;
    let channel = server.channel(loopback());
    let started = Instant::now();

    let deadline = Deadline::at(Instant::now() + SHORT);
    let error = deadline::scope(deadline, unary(&channel, HANG, "x"))
        .await
        .expect_err("the request deadline");
    assert_eq!(error.code(), Code::DeadlineExceeded);

    let mut request = Request::new(b"x".to_vec());
    request.set_timeout(SHORT);
    let error = unary_request(&channel, HANG, request)
        .await
        .expect_err("the request's own timeout");
    assert_eq!(error.code(), Code::DeadlineExceeded);
    assert!(started.elapsed() < Duration::from_secs(5));

    let expired = Deadline::at(Instant::now());
    let calls = server.calls().len();
    deadline::scope(expired, unary(&channel, ECHO, "x"))
        .await
        .expect_err("no time left");
    assert_eq!(server.calls().len(), calls, "nothing was sent");
}

#[tokio::test]
async fn a_dropped_call_gives_its_slot_back() {
    let server = Server::plain().await;
    let channel = server.channel(one_slot());
    let mut hanging = Box::pin(unary(&channel, HANG, "x"));
    tokio::time::timeout(SHORT, &mut hanging)
        .await
        .expect_err("the call hangs");
    let refused = unary(&channel, ECHO, "x").await.expect_err("full");
    assert!(is_saturated(&refused), "{refused:?}");
    assert_eq!(refused.code(), Code::ResourceExhausted);

    drop(hanging);

    unary(&channel, ECHO, "x").await.expect("the slot is free");
}

#[tokio::test]
async fn a_dropped_or_finished_stream_gives_its_slot_back() {
    let server = Server::plain().await;
    let channel = server.channel(one_slot()).streaming();

    let open = stream(&channel, QUIET, tokio_stream::empty())
        .await
        .expect("the stream opens");
    let refused = unary(&channel, ECHO, "x").await.expect_err("full");
    assert!(is_saturated(&refused), "{refused:?}");
    drop(open);

    let mut finished = stream(&channel, ECHO, tokio_stream::iter([b"x".to_vec()]))
        .await
        .expect("the slot is free");
    while finished.message().await.expect("message").is_some() {}

    unary(&channel, ECHO, "x")
        .await
        .expect("a finished stream holds no slot");
    drop(finished);
}

#[tokio::test]
async fn a_stream_holds_its_slot_between_messages() {
    let server = Server::plain().await;
    let channel = server.channel(one_slot()).streaming();
    let requests = tokio_stream::iter([b"x".to_vec()]).chain(tokio_stream::pending());
    let mut open = stream(&channel, ECHO, requests).await.expect("opens");
    assert_eq!(open.message().await.expect("echo"), Some(b"x".to_vec()));

    let refused = unary(&channel, ECHO, "x").await.expect_err("full");
    assert!(is_saturated(&refused), "{refused:?}");
}

#[tokio::test]
async fn a_dropped_probe_lets_the_next_call_close_the_circuit() {
    let server = Server::plain().await;
    let policy = BreakerPolicy {
        open_base: Duration::from_millis(50),
        ..BreakerPolicy::default()
    };
    let channel = server.channel(loopback().with_circuit_breaker(policy));
    assert!(circuit_opens_after(&channel, STATUS, code(Code::Unavailable)).await);
    tokio::time::sleep(SHORT).await;

    tokio::time::timeout(SHORT, unary(&channel, HANG, "x"))
        .await
        .expect_err("the probe hangs and is dropped");

    unary(&channel, ECHO, "x").await.expect("the next probe");
}

#[tokio::test]
async fn the_response_limit_covers_all_messages_of_a_call() {
    let server = Server::plain().await;
    let options = loopback().with_max_response_bytes(64).expect("limit");
    let channel = server.channel(options);
    unary(&channel, ECHO, vec![0; 32]).await.expect("small");

    let error = unary(&channel, ECHO, vec![0; 100])
        .await
        .expect_err("too large");
    assert_eq!(error.code(), Code::ResourceExhausted, "{error:?}");

    let messages = tokio_stream::iter([vec![0; 32], vec![0; 32]]);
    let mut answers = stream(&channel, ECHO, messages).await.expect("opens");
    let mut last = answers.message().await;
    while let Ok(Some(_)) = last {
        last = answers.message().await;
    }
    let error = last.expect_err("the total is over the limit");
    assert_eq!(error.code(), Code::ResourceExhausted, "{error:?}");
}
