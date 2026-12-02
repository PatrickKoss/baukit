use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use baukit_config::Secret;
use baukit_jobs::StoreError;
use baukit_ops::{
    jobs_admin::{FailedJobRequeue, REQUEUE_PATH},
    log_level::LOG_LEVEL_PATH,
};
use baukit_telemetry::{LogLevelControl, ReloadableFilter};
use tower::ServiceExt as _;
use uuid::Uuid;

use {{ context.app_crate }}_bin::LOG_LEVEL_REQUESTS_PER_PERIOD;
use {{ context.app_crate }}_bin::mount_log_level_route;
use {{ context.app_crate }}_bin::mount_requeue_route;

const JOB_TYPES: &[&str] = &["test.requeue"];
const OPS_TOKEN: &str = "expected-ops-admin-token";
const WORKER_TOKEN: &str = "expected-worker-admin-token";
const CLIENT_PORT: u16 = 40_002;

struct NoRequeue;

impl FailedJobRequeue for NoRequeue {
    async fn requeue_failed<'a>(
        &'a self,
        _job_type: &'a str,
        _ids: &'a [Uuid],
    ) -> Result<Vec<Uuid>, StoreError> {
        Ok(Vec::new())
    }
}

fn worker_operations(
    ops_token: Option<&Secret<String>>,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    let worker_token = Secret::new(WORKER_TOKEN.to_owned());
    let (filter, control) = LogLevelControl::reloadable("info")?;
    let operations = mount_requeue_route(
        Router::new(),
        Arc::new(NoRequeue),
        JOB_TYPES,
        Some(&worker_token),
    )?;
    let operations = mount_log_level_route(operations, control, ops_token)?;
    Ok((operations, filter))
}

fn from_operator(mut request: Request<Body>) -> Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            CLIENT_PORT,
        ))));
    request
}

fn log_level_request(token: &str) -> Result<Request<Body>, axum::http::Error> {
    Ok(from_operator(
        Request::put(LOG_LEVEL_PATH)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"filter":"baukit_jobs=debug","ttlSeconds":1}"#,
            ))?,
    ))
}

fn requeue_request() -> Result<Request<Body>, axum::http::Error> {
    Ok(from_operator(
        Request::post(REQUEUE_PATH)
            .header(header::AUTHORIZATION, format!("Bearer {WORKER_TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"jobType":"test.requeue","ids":["0190a5c4-0000-7000-8000-000000000000"]}"#,
            ))?,
    ))
}

#[tokio::test]
async fn the_worker_log_level_route_is_absent_without_an_ops_admin_token()
-> Result<(), Box<dyn Error>> {
    let (operations, _filter) = worker_operations(None)?;
    let response = operations.oneshot(log_level_request(OPS_TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn the_worker_log_level_route_rejects_the_requeue_token() -> Result<(), Box<dyn Error>> {
    let token = Secret::new(OPS_TOKEN.to_owned());
    let (operations, _filter) = worker_operations(Some(&token))?;
    let response = operations.oneshot(log_level_request(WORKER_TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn the_worker_log_level_quota_is_its_own_and_ends_in_429() -> Result<(), Box<dyn Error>> {
    let token = Secret::new(OPS_TOKEN.to_owned());
    let (operations, _filter) = worker_operations(Some(&token))?;
    for _ in 0..LOG_LEVEL_REQUESTS_PER_PERIOD {
        let response = operations
            .clone()
            .oneshot(log_level_request(OPS_TOKEN)?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = operations
        .clone()
        .oneshot(log_level_request(OPS_TOKEN)?)
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let response = operations.oneshot(requeue_request()?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}
