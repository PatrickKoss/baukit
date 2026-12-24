//! What a request gets when the arithmetic of its handler overflows. The case runs in a child
//! process, because the panic hook, the recorder and the subscriber are process-wide.

use std::{error::Error, process::Command};

use axum::{Router, body::Body, extract::Path, http::Request, http::StatusCode, routing::get};
use baukit_http::{HttpOptions, finalize};
use baukit_telemetry::{
    DeploymentEnvironment, LogFormat, ProcessKind, ServiceIdentity, TelemetryBuilder,
};
use serde_json::Value;
use tower::ServiceExt as _;

const CHILD_PROCESS: &str = "BAUKIT_TEST_HTTP_OVERFLOW_CHILD";
const TEST: &str = "overflow::an_overflow_answers_500_and_the_next_request_is_served";
const THIS_FILE: &str = "tests/overflow.rs";

async fn price(Path(quantity): Path<u32>) -> String {
    let cents = quantity * 100;
    cents.to_string()
}

async fn status_of(app: &Router, quantity: u32) -> Result<StatusCode, Box<dyn Error>> {
    let request = Request::builder()
        .uri(format!("/prices/{quantity}"))
        .body(Body::empty())?;
    Ok(app.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn an_overflow_answers_500_and_the_next_request_is_served() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CHILD_PROCESS).is_some() {
        return serve().await;
    }
    let output = Command::new(std::env::current_exe()?)
        .env(CHILD_PROCESS, "1")
        .args(["--exact", TEST, "--quiet", "--nocapture"])
        .output()?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let panics: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["target"] == "baukit::panic")
        .collect();
    assert_eq!(panics.len(), 1, "{stdout}");
    assert!(
        panics[0]["code.filepath"]
            .as_str()
            .is_some_and(|file| file.ends_with(THIS_FILE)),
        "{panics:?}"
    );
    Ok(())
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let identity = ServiceIdentity::new(
        "shop",
        ProcessKind::Api,
        "1.4.2",
        "a1b2c3d",
        DeploymentEnvironment::Testing,
    );
    let telemetry = TelemetryBuilder::new(identity)
        .log_format(LogFormat::Json)
        .filter("info")
        .sdk_disabled(true)
        .init()?;
    let app = finalize(
        Router::new().route("/prices/{quantity}", get(price)),
        HttpOptions::default(),
    );

    assert_eq!(
        status_of(&app, u32::MAX).await?,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(status_of(&app, 2).await?, StatusCode::OK);

    let metrics = telemetry.prometheus_handle().render();
    let samples: Vec<&str> = metrics
        .lines()
        .filter(|line| line.starts_with("panics_total"))
        .collect();
    assert_eq!(samples.len(), 1, "{samples:?}");
    assert!(samples[0].contains(THIS_FILE), "{samples:?}");
    assert!(samples[0].ends_with(" 1"), "{samples:?}");
    Ok(())
}
