#![cfg(test)]
#![cfg(feature = "platform")]
//! `HubOrganizations::subject_organizations_traced` reads the hub's trace clock
//! from the answer's `tracestate` in a trace build and ignores it otherwise.

use std::sync::Arc;

use axum::{
    Json, Router,
    http::{HeaderMap, HeaderName, HeaderValue},
    routing::get,
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::{
    HubClient, HubClientConfig, HubOrganizations, OrganizationGrants, OrganizationRole,
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PRODUCT: &str = "hebkit";
const SUBJECT: &str = "suite-test|alice";
const ORGANIZATION: Uuid = Uuid::from_u128(0x0a);
const BODY_LIMIT: usize = 16 * 1024;

struct Hub {
    base: String,
    server: JoinHandle<()>,
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn hub(tracestate: &'static [&'static str]) -> Result<Hub, Box<dyn std::error::Error>> {
    let answer = move || async move {
        let mut headers = HeaderMap::new();
        for value in tracestate {
            headers.append(
                HeaderName::from_static("tracestate"),
                HeaderValue::from_static(value),
            );
        }
        let body: Json<Value> = Json(json!({
            "items": [{ "organizationId": ORGANIZATION, "accountRole": "member" }],
            "nextCursor": null
        }));
        (headers, body)
    };
    let app = Router::new().route(
        "/api/platform/v1/accounts/{subject}/organizations",
        get(answer),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(Hub { base, server })
}

fn organizations(hub: &Hub) -> Result<HubOrganizations, Box<dyn std::error::Error>> {
    let config = HubClientConfig {
        api_url: format!("{}/api", hub.base),
        token: Some(LiveSecret::fixed(Secret::new(format!(
            "sbsvc_{}",
            Uuid::new_v4().simple()
        )))),
        ..HubClientConfig::default()
    };
    let guarded = GuardedClient::new(
        "hub",
        EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .with_error_body_limit(BODY_LIMIT)?,
    )?;
    Ok(HubOrganizations::new(Arc::new(HubClient::new(
        &config, PRODUCT, guarded,
    )?)))
}

async fn traced_clock(
    tracestate: &'static [&'static str],
) -> Result<Option<u64>, Box<dyn std::error::Error>> {
    let hub = hub(tracestate).await?;
    let (page, clock) = organizations(&hub)?
        .subject_organizations_traced(SUBJECT, None)
        .await?;
    let roles: Vec<_> = page
        .items
        .iter()
        .map(|item| (item.organization_id, item.account_role))
        .collect();
    assert_eq!(roles, [(ORGANIZATION, OrganizationRole::Member)]);
    Ok(clock)
}

#[tokio::test]
async fn an_answer_without_tracestate_has_no_clock() -> TestResult {
    assert_eq!(traced_clock(&[]).await?, None);
    Ok(())
}

#[tokio::test]
async fn two_tracestate_headers_give_no_clock() -> TestResult {
    assert_eq!(traced_clock(&["baukit=lc:3", "baukit=lc:4"]).await?, None);
    Ok(())
}

#[cfg(feature = "trace-validation")]
#[tokio::test]
async fn a_trace_build_reads_the_clock_from_tracestate() -> TestResult {
    assert_eq!(traced_clock(&["baukit=lc:7,vendor=x"]).await?, Some(7));
    Ok(())
}

#[cfg(feature = "trace-validation")]
#[tokio::test]
async fn a_malformed_clock_is_none() -> TestResult {
    assert_eq!(traced_clock(&["baukit=lc:seven"]).await?, None);
    Ok(())
}

#[cfg(not(feature = "trace-validation"))]
#[tokio::test]
async fn a_release_build_ignores_the_clock() -> TestResult {
    assert_eq!(traced_clock(&["baukit=lc:7"]).await?, None);
    Ok(())
}
