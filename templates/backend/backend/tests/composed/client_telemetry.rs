use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use axum::http::{Method, StatusCode};
use serde_json::json;

use crate::support::{self, Quota};

const ROUTE: &str = "/telemetry/v1/logs";

fn peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 9, 0, 1)), 40_000)
}

fn report() -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&json!({
        "resourceLogs": [{ "scopeLogs": [{ "logRecords": [{
            "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
            "attributes": [{ "key": "exception.type", "value": { "stringValue": "TypeError" } }]
        }] }] }]
    }))
}

/// Errors happen before sign-in, so the relay accepts reports without credentials.
#[tokio::test]
async fn accepts_a_report_without_credentials() -> Result<(), Box<dyn Error>> {
    let composed = support::compose(&Quota::GENEROUS{% if context.auth_enabled %}, None).await{% else %}){% endif %}?;
    let reply = support::send(
        &composed.api.router,
        support::request(Method::POST, ROUTE, peer(), None, report()?)?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn rejects_a_body_that_is_not_otlp_json() -> Result<(), Box<dyn Error>> {
    let composed = support::compose(&Quota::GENEROUS{% if context.auth_enabled %}, None).await{% else %}){% endif %}?;
    let reply = support::send(
        &composed.api.router,
        support::request(Method::POST, ROUTE, peer(), None, b"[1, 2".to_vec())?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    Ok(())
}
