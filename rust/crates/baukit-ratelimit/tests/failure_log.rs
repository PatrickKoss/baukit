#![cfg(test)]
use std::{
    error::Error,
    net::SocketAddr,
    time::{Duration, SystemTime},
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
    routing::get,
};
use baukit_auth::Principal;
use baukit_ratelimit::{
    AmountBudget as _, AmountBudgetStore, AmountBudgetStoreDecision,
    AuthenticatedRouteGroupOptions, FixedWindow, FixedWindowAmountBudget, FixedWindowBudgetOptions,
    Quota, RateLimitDecision, RateLimitFailMode, RateLimitOptions, RateLimitStore,
    RateLimitStoreError, authenticated_route_group, layers,
};
use baukit_test::{TraceCapture, assert_failure_logged_once, rejected_value_error};
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn Error>>;

const VALUE: &str = "a private note";

/// A store whose database rejects every statement and quotes a value of the row.
struct RejectingStore {
    reads_amounts: bool,
}

impl RejectingStore {
    const fn new() -> Self {
        Self {
            reads_amounts: false,
        }
    }
}

fn rejected() -> RateLimitStoreError {
    RateLimitStoreError::new(rejected_value_error(VALUE))
}

impl RateLimitStore for RejectingStore {
    async fn check_and_consume(
        &self,
        _key: &str,
        _quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        Err(rejected())
    }
}

impl AmountBudgetStore for RejectingStore {
    async fn check_and_consume_amount(
        &self,
        _key: &str,
        amount: u64,
        limit: u64,
        _now: SystemTime,
        _reset_at: SystemTime,
    ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
        if self.reads_amounts {
            return Ok(AmountBudgetStoreDecision {
                allowed: true,
                remaining: limit.saturating_sub(amount),
            });
        }
        Err(rejected())
    }

    async fn release_amount(
        &self,
        _key: &str,
        _amount: u64,
        _limit: u64,
        _now: SystemTime,
        _reset_at: SystemTime,
    ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
        Err(rejected())
    }
}

fn router() -> Router {
    Router::new().route("/", get(|| async { "served" }))
}

fn options() -> Result<RateLimitOptions, Box<dyn Error>> {
    Ok(RateLimitOptions::from_config(&Default::default())?)
}

fn budget(
    store: RejectingStore,
) -> Result<FixedWindowAmountBudget<RejectingStore>, Box<dyn Error>> {
    let window = FixedWindow::utc_day();
    let options = FixedWindowBudgetOptions::new("tokens", window, 10, RateLimitFailMode::Open)?;
    Ok(FixedWindowAmountBudget::new(store, options))
}

#[tokio::test]
async fn the_ip_limit_logs_a_store_failure_without_values() -> TestResult {
    let capture = TraceCapture::install();
    let mut request = Request::new(Body::empty());
    let peer = "192.0.2.10:1234".parse::<SocketAddr>()?;
    request.extensions_mut().insert(ConnectInfo(peer));

    let limited = layers(router(), RejectingStore::new(), options()?);
    assert_eq!(limited.oneshot(request).await?.status(), StatusCode::OK);

    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}

#[tokio::test]
async fn a_route_group_logs_a_store_failure_without_values() -> TestResult {
    let capture = TraceCapture::install();
    let quota = Quota::new(1, Duration::from_secs(60), 0)?;
    let limited = authenticated_route_group(
        router(),
        RejectingStore::new(),
        AuthenticatedRouteGroupOptions::new("writes", quota, &options()?)?,
        |principal: &Principal| principal.subject().to_owned(),
        |_| true,
    );
    let mut request = Request::new(Body::empty());
    request.extensions_mut().insert(Principal::new("alice"));
    limited.oneshot(request).await?;

    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}

#[tokio::test]
async fn an_amount_budget_logs_a_failed_consume_without_values() -> TestResult {
    let capture = TraceCapture::install();

    budget(RejectingStore::new())?.consume("alice", 1).await;

    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}

#[tokio::test]
async fn an_amount_budget_logs_a_failed_release_without_values() -> TestResult {
    let capture = TraceCapture::install();
    let budget = budget(RejectingStore {
        reads_amounts: true,
    })?;
    let window = budget.consume("alice", 1).await.window.ok_or("no window")?;

    budget.release("alice", 1, window).await;

    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}

#[cfg(feature = "browser-session")]
#[tokio::test]
async fn the_browser_session_limit_logs_a_store_failure_without_values() -> TestResult {
    use baukit_auth::browser_session::{
        AUTH_SESSION_ID_LIMIT, BrowserSessionRateLimiter as _, RateLimitSubject,
    };

    let capture = TraceCapture::install();
    let limiter =
        baukit_ratelimit::StoreBrowserSessionRateLimiter::new(RejectingStore::new(), options()?);

    limiter
        .check(AUTH_SESSION_ID_LIMIT, RateLimitSubject::SessionId("a"))
        .await;

    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}
