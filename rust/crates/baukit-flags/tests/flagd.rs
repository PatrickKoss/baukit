//! Evaluations against a real flagd over OFREP.

use std::time::{Duration, Instant};

use baukit_flags::{ErrorCode, EvaluationContext, FlagPort, FlagdOfrep, Flags, Reason};
use baukit_test::StartContainer as _;
use testcontainers::{ContainerAsync, GenericImage, ImageExt as _, core::IntoContainerPort as _};
use url::Url;

const FLAGD_IMAGE: &str = "ghcr.io/open-feature/flagd";
const FLAGD_TAG: &str =
    "v0.19.0@sha256:ff8a3331927805db001af431d27580a404e3dbcdcc1b94426984c46f7564d808";
const OFREP_PORT: u16 = 8016;
const FLAG_FILE: &str = "/etc/flagd/flags.json";
const READY_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const DOWN_UPPER_BOUND: Duration = Duration::from_secs(2);
const FLAGS: &str = r#"{
  "$schema": "https://flagd.dev/schema/v0/flags.json",
  "flags": {
    "new-checkout": {
      "state": "ENABLED",
      "variants": {"on": true, "off": false},
      "defaultVariant": "off",
      "targeting": {"if": [{"==": [{"var": "plan"}, "pro"]}, "on", null]}
    },
    "page-size": {
      "state": "ENABLED",
      "variants": {"small": 10, "large": 50},
      "defaultVariant": "large"
    }
  }
}"#;

async fn start_flagd() -> Result<(ContainerAsync<GenericImage>, Flags), Box<dyn std::error::Error>>
{
    let container = GenericImage::new(FLAGD_IMAGE, FLAGD_TAG)
        .with_exposed_port(OFREP_PORT.tcp())
        .with_copy_to(FLAG_FILE, FLAGS.as_bytes().to_vec())
        .with_cmd(["start", "--uri", "file:/etc/flagd/flags.json"])
        .with_labels(baukit_test::container_labels())
        .start_container()
        .await?;
    let host = container.get_host().await?;
    let port = container.get_host_port_ipv4(OFREP_PORT).await?;
    let flags = Flags::Flagd(Box::new(FlagdOfrep::in_cluster(Url::parse(&format!(
        "http://{host}:{port}"
    ))?)?));
    let started = Instant::now();
    while flags
        .evaluate("page-size", 0_i64, &EvaluationContext::new())
        .await
        .reason
        == Reason::Error
    {
        if started.elapsed() > READY_TIMEOUT {
            return Err("flagd did not answer OFREP in time".into());
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    Ok((container, flags))
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn evaluates_typed_flags_with_targeting() -> Result<(), Box<dyn std::error::Error>> {
    let (_container, flags) = start_flagd().await?;

    let pro = EvaluationContext::for_subject("user-1").with_attribute("plan", "pro");
    let targeted = flags.evaluate("new-checkout", false, &pro).await;
    assert!(targeted.value);
    assert_eq!(targeted.variant.as_deref(), Some("on"));
    assert_eq!(targeted.reason, Reason::TargetingMatch);

    let free = EvaluationContext::for_subject("user-2").with_attribute("plan", "free");
    let fallback = flags.evaluate("new-checkout", true, &free).await;
    assert!(!fallback.value);
    assert_eq!(fallback.variant.as_deref(), Some("off"));

    let size = flags
        .evaluate("page-size", 0_i64, &EvaluationContext::new())
        .await;
    assert_eq!((size.value, size.reason), (50, Reason::Static));

    let missing = flags
        .evaluate("no-such-flag", 7_i64, &EvaluationContext::new())
        .await;
    assert_eq!(
        (missing.value, missing.reason, missing.error_code),
        (7, Reason::Error, Some(ErrorCode::FlagNotFound))
    );

    let mismatch = flags
        .evaluate("page-size", "x".to_owned(), &EvaluationContext::new())
        .await;
    assert_eq!(
        (mismatch.value.as_str(), mismatch.error_code),
        ("x", Some(ErrorCode::TypeMismatch))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_stopped_flagd_returns_the_default() -> Result<(), Box<dyn std::error::Error>> {
    let (container, flags) = start_flagd().await?;
    container.stop().await?;

    let started = Instant::now();
    let result = flags
        .evaluate("new-checkout", true, &EvaluationContext::new())
        .await;
    assert!(result.value);
    assert_eq!(result.reason, Reason::Error);
    assert_eq!(result.error_code, Some(ErrorCode::ProviderNotReady));
    assert!(started.elapsed() < DOWN_UPPER_BOUND);
    Ok(())
}
