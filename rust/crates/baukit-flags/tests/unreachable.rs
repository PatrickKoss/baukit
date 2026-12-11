//! A flagd that is down or slow yields the typed default, fast.

use std::time::{Duration, Instant};

use baukit_flags::{ErrorCode, EvaluationContext, FlagPort, FlagdOfrep, Flags, Reason};
use tokio::net::TcpListener;
use url::Url;

const UPPER_BOUND: Duration = Duration::from_secs(2);

async fn evaluate_against(
    base: &str,
) -> Result<(baukit_flags::FlagResult<bool>, Duration), Box<dyn std::error::Error>> {
    let flags = Flags::Flagd(Box::new(FlagdOfrep::in_cluster(Url::parse(base)?)?));
    let started = Instant::now();
    let result = flags
        .evaluate("kill-switch", true, &EvaluationContext::new())
        .await;
    Ok((result, started.elapsed()))
}

#[tokio::test]
async fn a_closed_port_returns_the_default() -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let (result, elapsed) = evaluate_against(&format!("http://127.0.0.1:{port}")).await?;
    assert!(result.value);
    assert_eq!(result.reason, Reason::Error);
    assert_eq!(result.error_code, Some(ErrorCode::ProviderNotReady));
    assert!(elapsed < UPPER_BOUND, "took {elapsed:?}");
    Ok(())
}

#[tokio::test]
async fn a_server_that_never_answers_returns_the_default() -> Result<(), Box<dyn std::error::Error>>
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let (result, elapsed) = evaluate_against(&format!("http://127.0.0.1:{port}")).await?;
    silent.abort();
    assert!(result.value);
    assert_eq!(result.error_code, Some(ErrorCode::ProviderNotReady));
    assert!(elapsed < UPPER_BOUND, "took {elapsed:?}");
    Ok(())
}
