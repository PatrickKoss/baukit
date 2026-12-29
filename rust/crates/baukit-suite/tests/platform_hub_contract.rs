#![cfg(test)]
#![cfg(feature = "platform")]
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::{
    Credits, ErasureReport, HubClient, HubClientConfig, HubCredits, HubOrganizations,
    HubPreferences, OrganizationDirectory, PlatformTicketSource, TicketSource,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPENAPI: &str = include_str!("../../../../fixtures/platform-api/v1/openapi.json");
const JSON_SCHEMA_DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
const API_PREFIX: &str = "/api";
const BODY_LIMIT: usize = 64 * 1024;
const PRODUCT: &str = "example-product";
const SUBJECT: &str = "suite-dev|alice";
const ID: &str = "018f1234-5678-7abc-8def-012345678901";

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    query: Vec<String>,
    headers: Vec<String>,
    body: Option<Value>,
}

const UNDECLARED_HEADERS: [&str; 1] = ["idempotency-key"];

async fn record(State(requests): State<Arc<Mutex<Vec<Recorded>>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, BODY_LIMIT).await.unwrap_or_default();
    requests.lock().expect("requests").push(Recorded {
        method: parts.method.as_str().to_ascii_lowercase(),
        path: parts.uri.path().to_owned(),
        query: parts
            .uri
            .query()
            .map(|query| {
                url::form_urlencoded::parse(query.as_bytes())
                    .map(|(name, _)| name.into_owned())
                    .collect()
            })
            .unwrap_or_default(),
        headers: parts
            .headers
            .keys()
            .map(|name| name.as_str().to_owned())
            .filter(|name| UNDECLARED_HEADERS.contains(&name.as_str()))
            .collect(),
        body: (!bytes.is_empty()).then(|| serde_json::from_slice(&bytes).unwrap_or(Value::Null)),
    });
    (
        StatusCode::FORBIDDEN,
        Json(json!({"error": {"code": "platform_scope_missing"}})),
    )
        .into_response()
}

async fn recorded_requests_of_every_hub_call() -> Result<Vec<Recorded>, Box<dyn std::error::Error>>
{
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(record)
        .with_state(Arc::clone(&requests));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("contract hub");
    });
    let config = HubClientConfig {
        api_url: format!("{base}{API_PREFIX}"),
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
    let hub = Arc::new(HubClient::new(&config, PRODUCT, guarded)?);
    let id = Uuid::parse_str(ID)?;

    let credits = HubCredits::new(Arc::clone(&hub));
    let _ = credits.balance(SUBJECT).await;
    let _ = credits.reserve(SUBJECT, 5, "contract-key").await;
    let _ = credits.settle(id, 3).await;
    let _ = credits.release(id).await;
    let organizations = HubOrganizations::new(Arc::clone(&hub));
    let _ = organizations.summary(id).await;
    let _ = organizations.members(id, Some("cursor")).await;
    let _ = organizations
        .organizations_for_subject(SUBJECT, Some("cursor"))
        .await;
    let _ = PlatformTicketSource::new(Arc::clone(&hub))
        .ticket(SUBJECT)
        .await;
    let _ = hub.report_erasure(id, ErasureReport::Completed).await;
    let _ = hub
        .report_erasure(
            id,
            ErasureReport::Failed {
                error_code: "store_unavailable",
            },
        )
        .await;

    let _ = HubPreferences::new(hub).read(SUBJECT, 1).await;

    server.abort();
    let recorded = requests.lock().expect("requests").clone();
    Ok(recorded)
}

fn template_matches(template: &str, path: &str) -> bool {
    let template: Vec<&str> = template.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    template.len() == path.len()
        && template.iter().zip(&path).all(|(expected, actual)| {
            (expected.starts_with('{') && expected.ends_with('}') && !actual.is_empty())
                || expected == actual
        })
}

fn operation<'a>(document: &'a Value, request: &Recorded) -> Result<&'a Value, String> {
    let path = request
        .path
        .strip_prefix(API_PREFIX)
        .ok_or_else(|| format!("{} misses the API prefix", request.path))?;
    let paths = document["paths"]
        .as_object()
        .ok_or("the contract has no paths")?;
    let mut candidates = paths
        .iter()
        .filter(|(template, _)| template_matches(template, path))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(template, _)| template.matches('{').count());
    let (_, item) = candidates
        .first()
        .ok_or_else(|| format!("the contract has no path for {path}"))?;
    item.get(&request.method)
        .ok_or_else(|| format!("the contract has no {} {path}", request.method))
}

fn declared(operation: &Value, location: &str) -> Vec<String> {
    operation["parameters"]
        .as_array()
        .map(|parameters| {
            parameters
                .iter()
                .filter(|parameter| parameter["in"] == location)
                .filter_map(|parameter| parameter["name"].as_str())
                .map(str::to_ascii_lowercase)
                .collect()
        })
        .unwrap_or_default()
}

fn check_parameters(operation: &Value, request: &Recorded) -> Result<(), String> {
    for (location, sent) in [("query", &request.query), ("header", &request.headers)] {
        let declared = declared(operation, location);
        if let Some(name) = sent
            .iter()
            .find(|name| !declared.contains(&name.to_ascii_lowercase()))
        {
            return Err(format!(
                "{} sends undeclared {location} {name}",
                request.path
            ));
        }
    }
    Ok(())
}

fn check_body(document: &Value, operation: &Value, request: &Recorded) -> Result<(), String> {
    let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
    let body = match (&request.body, schema.is_null()) {
        (None, true) => return Ok(()),
        (None, false) if operation["requestBody"]["required"] != true => return Ok(()),
        (None, false) => return Err(format!("{} sends no body", request.path)),
        (Some(_), true) => return Err(format!("{} sends a body", request.path)),
        (Some(body), false) => body,
    };
    let wrapper = json!({
        "$schema": JSON_SCHEMA_DIALECT,
        "components": document["components"],
        "allOf": [schema],
    });
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&wrapper)
        .map_err(|error| error.to_string())?;
    let violations = validator
        .iter_errors(body)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!("{} body {body}: {violations:?}", request.path))
    }
}

#[tokio::test]
async fn every_hub_request_matches_the_pinned_platform_contract() -> TestResult {
    let document: Value = serde_json::from_str(OPENAPI)?;
    let requests = recorded_requests_of_every_hub_call().await?;
    assert_eq!(requests.len(), 11, "{requests:#?}");
    let failures = requests
        .iter()
        .filter_map(|request| {
            operation(&document, request)
                .and_then(|operation| {
                    check_parameters(operation, request)?;
                    check_body(&document, operation, request)
                })
                .err()
        })
        .collect::<Vec<_>>();
    assert!(failures.is_empty(), "{failures:#?}");
    Ok(())
}

#[test]
fn the_contract_check_refuses_an_unknown_path_an_extra_field_a_header_and_a_body() -> TestResult {
    let document: Value = serde_json::from_str(OPENAPI)?;
    let completion = Recorded {
        method: "post".to_owned(),
        path: format!("{API_PREFIX}/platform/v1/erasures/{ID}/completion"),
        query: Vec::new(),
        headers: vec!["idempotency-key".to_owned()],
        body: Some(json!({"productId": PRODUCT})),
    };
    assert!(operation(&document, &completion).is_err());
    let receipt = Recorded {
        path: format!("{API_PREFIX}/platform/v1/erasures/{ID}/receipts"),
        ..completion
    };
    let receipt_operation = operation(&document, &receipt)?;
    assert!(check_body(&document, receipt_operation, &receipt).is_err());
    assert!(check_parameters(receipt_operation, &receipt).is_err());
    let release = Recorded {
        path: format!("{API_PREFIX}/platform/v1/credits/reservations/{ID}/release"),
        headers: Vec::new(),
        body: Some(json!({})),
        ..receipt
    };
    let release_operation = operation(&document, &release)?;
    assert!(check_body(&document, release_operation, &release).is_err());
    Ok(())
}
