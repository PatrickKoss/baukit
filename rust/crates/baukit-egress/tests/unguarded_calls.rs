//! Mail over a plain SMTP connection, which no guarded client opens.

use std::{future::pending, io, time::Duration};

use baukit_egress::{EGRESS_DESTINATION_INFO, EGRESS_REQUESTS_TOTAL, UnguardedCalls};
use baukit_http::RetryClass;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusRecorder};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    net::{TcpListener, TcpStream},
};

#[derive(Debug, thiserror::Error)]
enum MailError {
    #[error("connection failed")]
    Io(#[from] io::Error),
    #[error("the server answered {0}")]
    Refused(u16),
}

fn classify(error: &MailError) -> RetryClass {
    match error {
        MailError::Io(_) | MailError::Refused(400..=499) => RetryClass::Unavailable,
        MailError::Refused(535) => RetryClass::Revoked,
        MailError::Refused(_) => RetryClass::Permanent,
    }
}

/// Answers one SMTP session, with `recipient_reply` to `RCPT TO`.
async fn smtp_server(recipient_reply: &'static str) -> io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let mut stream = BufReader::new(stream);
        stream.write_all(b"220 ready\r\n").await?;
        let mut line = String::new();
        while stream.read_line(&mut line).await? > 0 {
            let reply = match line.get(..4) {
                Some("RCPT") => recipient_reply,
                Some("DATA") => "354 go on",
                Some("QUIT") => "221 bye",
                _ if line == ".\r\n" || line.starts_with("EHLO") || line.starts_with("MAIL") => {
                    "250 ok"
                }
                _ => "",
            };
            if !reply.is_empty() {
                stream.write_all(format!("{reply}\r\n").as_bytes()).await?;
            }
            line.clear();
        }
        io::Result::Ok(())
    });
    Ok(port)
}

async fn send_mail(port: u16) -> Result<(), MailError> {
    let mut stream = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await?);
    expect_reply(&mut stream).await?;
    for command in [
        "EHLO client.example",
        "MAIL FROM:<app@example.com>",
        "RCPT TO:<person@example.com>",
        "DATA",
        "Subject: Hello\r\n\r\nHi\r\n.",
        "QUIT",
    ] {
        stream.write_all(command.as_bytes()).await?;
        stream.write_all(b"\r\n").await?;
        expect_reply(&mut stream).await?;
    }
    Ok(())
}

async fn expect_reply(stream: &mut BufReader<TcpStream>) -> Result<(), MailError> {
    let mut reply = String::new();
    stream.read_line(&mut reply).await?;
    let code = reply
        .get(..3)
        .and_then(|code| code.parse().ok())
        .ok_or(io::ErrorKind::InvalidData)
        .map_err(io::Error::from)?;
    if code >= 400 {
        return Err(MailError::Refused(code));
    }
    Ok(())
}

fn series(recorder: &PrometheusRecorder, family: &str) -> Vec<String> {
    let mut lines: Vec<_> = recorder
        .handle()
        .render()
        .lines()
        .filter(|line| line.starts_with(family))
        .map(str::to_owned)
        .collect();
    lines.sort();
    lines
}

const REGISTERED: &str = r#"egress_requests_total{destination="mail"} 0"#;

#[tokio::test]
async fn an_accepted_mail_counts_as_one_success() -> Result<(), MailError> {
    let recorder = PrometheusBuilder::new().build_recorder();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let calls = UnguardedCalls::new("mail", Some("SMTP.Example.com"));
    assert_eq!(series(&recorder, EGRESS_REQUESTS_TOTAL), [REGISTERED]);

    let port = smtp_server("250 ok").await?;
    calls.count(send_mail(port), classify).await?;

    assert_eq!(
        series(&recorder, EGRESS_REQUESTS_TOTAL),
        [
            r#"egress_requests_total{destination="mail",status="none",outcome="success"} 1"#,
            REGISTERED,
        ]
    );
    assert_eq!(
        series(&recorder, EGRESS_DESTINATION_INFO),
        [r#"egress_destination_info{destination="mail",server_address="smtp.example.com"} 1"#]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_mail_counts_with_the_outcome_of_the_refusal() -> Result<(), MailError> {
    for (reply, code, outcome) in [
        ("550 no such mailbox", 550, "permanent"),
        ("451 try again later", 451, "unavailable"),
        ("535 bad credentials", 535, "revoked"),
    ] {
        let recorder = PrometheusBuilder::new().build_recorder();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let calls = UnguardedCalls::new("mail", Some("smtp.example.com"));

        let port = smtp_server(reply).await?;
        let refused = calls.count(send_mail(port), classify).await;

        assert!(
            matches!(refused, Err(MailError::Refused(got)) if got == code),
            "{refused:?}"
        );
        assert_eq!(
            series(&recorder, EGRESS_REQUESTS_TOTAL),
            [
                format!(
                    r#"egress_requests_total{{destination="mail",status="none",outcome="{outcome}"}} 1"#
                ),
                REGISTERED.to_owned(),
            ]
        );
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_dropped_call_counts_as_canceled() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let calls = UnguardedCalls::new("mail", None);

    let call = calls.count(pending::<Result<(), MailError>>(), classify);
    let ended = tokio::time::timeout(Duration::from_secs(1), call).await;

    assert!(ended.is_err());
    assert!(
        series(&recorder, EGRESS_REQUESTS_TOTAL).contains(
            &r#"egress_requests_total{destination="mail",status="none",outcome="canceled"} 1"#
                .to_owned()
        )
    );
    assert_eq!(
        series(&recorder, EGRESS_DESTINATION_INFO),
        [r#"egress_destination_info{destination="mail",server_address="user-chosen"} 1"#]
    );
}
