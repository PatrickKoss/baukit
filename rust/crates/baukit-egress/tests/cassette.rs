#![cfg(test)]
use std::error::Error;

use baukit_core::capture::{CapturedBody, Exchange, RawExchange, RecordingHandle, scope};
use baukit_egress::{
    AddressPolicy, AllowedEndpoint, CassetteTransport, EgressError, EgressOptions, EgressRequest,
    EgressTransport, GuardedClient, UnrecordedReason,
};
use baukit_http::capture::Redactor;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
const BODY: &str = r#"{"id":"msg-1","email":"ada@example.com"}"#;

async fn one_shot_server() -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("connection");
        let mut buffer = [0; 4096];
        assert!(socket.read(&mut buffer).await.expect("request") > 0);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BODY}",
            BODY.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("response");
    });
    Ok((port, task))
}

fn client(port: u16) -> Result<GuardedClient, Box<dyn Error>> {
    let endpoint = AllowedEndpoint::new("127.0.0.1", port, true)?;
    let options = EgressOptions::default().with_policy(AddressPolicy::OnlyEndpoint(endpoint));
    Ok(GuardedClient::new("cassette-test", options)?)
}

fn redacted(redactor: &Redactor, raw: &RawExchange) -> Exchange {
    Exchange {
        method: raw.method.clone(),
        target: redactor.target(&raw.target),
        request_headers: redactor.headers(&raw.request_headers),
        request_body: redactor.body(&raw.request_body),
        status: raw.status,
        response_headers: redactor.headers(&raw.response_headers),
        response_body: redactor.body(&raw.response_body),
        duration_ms: 0,
    }
}

fn send(port: u16) -> Result<EgressRequest, Box<dyn Error>> {
    let url = Url::parse(&format!("http://127.0.0.1:{port}/v1/send?token=abc"))?;
    Ok(EgressRequest::post(url).with_body(r#"{"to":"ada@example.com"}"#))
}

#[tokio::test]
async fn a_recorded_call_replays_without_the_network() -> Result<(), Box<dyn Error>> {
    let (port, server) = one_shot_server().await?;
    let handle = RecordingHandle::default();
    let live = scope(handle.clone(), client(port)?.execute(send(port)?)).await?;
    server.await?;
    let recording = handle.take();
    assert_eq!(recording.egress.len(), 1);

    let redactor = Redactor::new(KEY, [], ["email"]);
    let exchange = redacted(&redactor, &recording.egress[0]);
    assert_eq!(exchange.status, 200);
    let CapturedBody::Json { value } = exchange.response_body.clone() else {
        panic!("the JSON response stays JSON");
    };
    assert_eq!(value["id"], "msg-1");

    let transport = CassetteTransport::new([exchange]);
    let replaying = client(port)?.with_transport(EgressTransport::Cassette(transport.clone()));
    let replayed = replaying.execute(send(port)?).await?;
    assert_eq!(replayed.status(), live.status());
    let replayed_body: serde_json::Value = serde_json::from_slice(replayed.body())?;
    assert_eq!(replayed_body, value);
    assert_eq!(transport.remaining(), 0);
    Ok(())
}

fn recorded(target: &str, status: u16) -> Exchange {
    Exchange {
        method: "POST".to_owned(),
        target: target.to_owned(),
        request_headers: Vec::new(),
        request_body: CapturedBody::Empty,
        status,
        response_headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        response_body: CapturedBody::Json {
            value: serde_json::json!({"ok": true}),
        },
        duration_ms: 1,
    }
}

#[tokio::test]
async fn an_unrecorded_call_fails_with_the_typed_error() -> Result<(), Box<dyn Error>> {
    let transport = CassetteTransport::new([recorded("http://127.0.0.1:9/v1/other", 200)]);
    let replaying = client(9)?.with_transport(EgressTransport::Cassette(transport));
    let mismatch = replaying.execute(send(9)?).await.expect_err("another URL");
    assert!(
        matches!(
            mismatch,
            EgressError::Unrecorded {
                reason: UnrecordedReason::Mismatch,
                ..
            }
        ),
        "{mismatch:?}"
    );
    assert_eq!(mismatch.code(), "unrecorded");
    assert!(!mismatch.is_retryable());
    let exhausted = replaying.execute(send(9)?).await.expect_err("nothing left");
    assert!(matches!(
        exhausted,
        EgressError::Unrecorded {
            reason: UnrecordedReason::Exhausted,
            ..
        }
    ));
    Ok(())
}

#[tokio::test]
async fn a_recorded_error_status_replays_as_a_status_error() -> Result<(), Box<dyn Error>> {
    let transport = CassetteTransport::new([recorded("http://127.0.0.1:9/v1/send", 429)]);
    let replaying = client(9)?.with_transport(EgressTransport::Cassette(transport));
    let error = replaying.execute(send(9)?).await.expect_err("429");
    assert!(matches!(error, EgressError::Status { status, .. } if status.as_u16() == 429));
    Ok(())
}
