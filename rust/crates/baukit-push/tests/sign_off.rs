#![cfg(test)]
//! A device without a session removes its own registration and nothing else.

use std::{
    error::Error,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use baukit_push::{
    DeviceInstallSecret, DevicePlatform, DeviceRegistration, DeviceRegistry, DeviceToken,
    MemoryDeviceRegistry, PUSH_SIGN_OFF_ROUTE, push_sign_off_router,
};
use baukit_ratelimit::{
    InMemoryRateLimitStore, Quota, RateLimitDecision, RateLimitOptions, RateLimitStore,
    RateLimitStoreError,
};
use jiff::Timestamp;
use serde_json::json;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const OWNER: Uuid = Uuid::from_u128(1);
const PHONE: &str = "phone-token";
const PHONE_SECRET: &str = "phone-install-secret";
const TABLET: &str = "tablet-token";
const TABLET_SECRET: &str = "tablet-install-secret";
const LEGACY: &str = "legacy-token";

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("logs").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct DownStore;

impl RateLimitStore for DownStore {
    async fn check_and_consume(
        &self,
        _key: &str,
        _quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        Err(RateLimitStoreError::unavailable("down"))
    }
}

async fn registry() -> Result<MemoryDeviceRegistry, TestError> {
    let registry = MemoryDeviceRegistry::new();
    for (token, secret) in [
        (PHONE, Some(PHONE_SECRET)),
        (TABLET, Some(TABLET_SECRET)),
        (LEGACY, None),
    ] {
        let mut registration = DeviceRegistration::new(
            OWNER,
            DeviceToken::new(token)?,
            DevicePlatform::Android,
            Timestamp::UNIX_EPOCH,
        );
        if let Some(secret) = secret {
            registration = registration.with_install_secret(DeviceInstallSecret::new(secret)?);
        }
        registry.register(registration).await?;
    }
    Ok(registry)
}

async fn tokens(registry: &MemoryDeviceRegistry) -> Result<Vec<String>, TestError> {
    let mut tokens = registry
        .list_for_owner(OWNER)
        .await?
        .iter()
        .map(|device| device.token.expose().to_owned())
        .collect::<Vec<_>>();
    tokens.sort();
    Ok(tokens)
}

fn router(registry: &MemoryDeviceRegistry) -> Result<Router, TestError> {
    Ok(push_sign_off_router(
        registry.clone(),
        InMemoryRateLimitStore::new(16)?,
        RateLimitOptions::default(),
    ))
}

async fn post(router: &Router, body: impl Into<Body>) -> Result<(StatusCode, String), TestError> {
    let request = Request::post(PUSH_SIGN_OFF_ROUTE)
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40_000))))
        .body(body.into())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    Ok((status, String::from_utf8(body.to_vec())?))
}

fn device(token: &str, secret: &str) -> String {
    json!({ "token": token, "installSecret": secret }).to_string()
}

#[tokio::test]
async fn every_well_formed_request_gets_the_same_answer_and_removes_at_most_its_device()
-> Result<(), TestError> {
    let registry = registry().await?;
    let router = router(&registry)?;
    let same = (StatusCode::NO_CONTENT, String::new());

    for refused in [
        device("unknown-token", PHONE_SECRET),
        device(PHONE, TABLET_SECRET),
        device(LEGACY, PHONE_SECRET),
    ] {
        assert_eq!(post(&router, refused).await?, same);
    }
    assert_eq!(tokens(&registry).await?, [LEGACY, PHONE, TABLET]);

    for _ in 0..2 {
        assert_eq!(post(&router, device(PHONE, PHONE_SECRET)).await?, same);
        assert_eq!(tokens(&registry).await?, [LEGACY, TABLET]);
    }
    Ok(())
}

#[tokio::test]
async fn a_malformed_or_large_body_is_refused() -> Result<(), TestError> {
    let registry = registry().await?;
    let router = router(&registry)?;
    for malformed in [
        String::new(),
        json!({ "token": PHONE }).to_string(),
        device("", PHONE_SECRET),
        device(PHONE, "short"),
    ] {
        assert_eq!(post(&router, malformed).await?.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        post(&router, "x".repeat(4096)).await?.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    Ok(())
}

#[tokio::test]
async fn the_route_is_limited_even_when_the_api_turns_its_limits_off() -> Result<(), TestError> {
    let registry = registry().await?;
    let mut options = RateLimitOptions::default();
    options.ip.enabled = false;
    options.ip.quota = Quota::new(2, Duration::from_secs(60), 0)?;
    let router = push_sign_off_router(registry.clone(), InMemoryRateLimitStore::new(16)?, options);

    for _ in 0..2 {
        let (status, _) = post(&router, device(PHONE, TABLET_SECRET)).await?;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let (status, _) = post(&router, device(PHONE, PHONE_SECRET)).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(tokens(&registry).await?, [LEGACY, PHONE, TABLET]);
    Ok(())
}

#[tokio::test]
async fn the_route_refuses_requests_while_the_limiter_is_down() -> Result<(), TestError> {
    let registry = registry().await?;
    let router = push_sign_off_router(registry.clone(), DownStore, RateLimitOptions::default());

    let (status, _) = post(&router, device(PHONE, PHONE_SECRET)).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(tokens(&registry).await?, [LEGACY, PHONE, TABLET]);
    Ok(())
}

#[tokio::test]
async fn neither_logs_nor_answers_contain_the_token_or_the_secret() -> Result<(), TestError> {
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .finish();
    let _guard = baukit_test::capture_default(subscriber);
    tracing::trace!("capture works");

    let registry = registry().await?;
    let router = router(&registry)?;
    let mut answers = String::new();
    for body in [
        device(PHONE, TABLET_SECRET),
        device(PHONE, PHONE_SECRET),
        json!([PHONE, PHONE_SECRET, 1]).to_string(),
        json!({ "token": { "inner": PHONE }, "installSecret": PHONE_SECRET }).to_string(),
    ] {
        answers.push_str(&post(&router, body).await?.1);
    }

    let logs = String::from_utf8(logs.0.lock().expect("logs").clone())?;
    assert!(logs.contains("capture works"));
    for private in [PHONE, PHONE_SECRET, TABLET_SECRET] {
        assert!(!logs.contains(private), "{private} leaked into {logs}");
        assert!(
            !answers.contains(private),
            "{private} leaked into {answers}"
        );
    }
    Ok(())
}
