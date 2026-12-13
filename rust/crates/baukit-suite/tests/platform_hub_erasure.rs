#![cfg(test)]
#![cfg(feature = "platform")]
use axum::{
    Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::{HubClient, HubClientConfig, HubError};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PRODUCT: &str = "hebkit";
const ERASURE: &str = "018f1234-5678-7abc-8def-0123456789ab";
const BODY_LIMIT: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Recorded {
    method: String,
    path: String,
    authorization: Option<String>,
    idempotency_key: Option<String>,
    body: Value,
}

#[derive(Default)]
struct HubState {
    statuses: Mutex<VecDeque<u16>>,
    requests: Mutex<Vec<Recorded>>,
}

fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn record(State(state): State<Arc<HubState>>, request: Request) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_owned();
    let authorization = header(&request, "authorization");
    let idempotency_key = header(&request, "idempotency-key");
    let bytes = to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .unwrap_or_else(|_| Bytes::new());
    state.requests.lock().expect("requests").push(Recorded {
        method,
        path,
        authorization,
        idempotency_key,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    });
    let status = state
        .statuses
        .lock()
        .expect("statuses")
        .pop_front()
        .unwrap_or(204);
    let status = StatusCode::from_u16(status).expect("status");
    if status.is_success() {
        status.into_response()
    } else {
        (
            status,
            axum::Json(json!({"error": {"code": "erasureUnknown"}})),
        )
            .into_response()
    }
}

struct MockHub {
    state: Arc<HubState>,
    base: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for MockHub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl MockHub {
    async fn start(statuses: &[u16]) -> Result<Self, Box<dyn std::error::Error>> {
        let state = Arc::new(HubState::default());
        state
            .statuses
            .lock()
            .expect("statuses")
            .extend(statuses.iter().copied());
        let app = Router::new()
            .fallback(record)
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("mock hub");
        });
        Ok(Self {
            state,
            base,
            server,
        })
    }

    fn client(&self, token: &str) -> Result<HubClient, Box<dyn std::error::Error>> {
        let config = HubClientConfig {
            api_url: format!("{}/api", self.base),
            token: Some(LiveSecret::fixed(Secret::new(token.to_owned()))),
            ..HubClientConfig::default()
        };
        let guarded = GuardedClient::new(
            "hub",
            EgressOptions::default()
                .with_policy(AddressPolicy::AllowLoopback)
                .with_error_body_limit(BODY_LIMIT)?,
        )?;
        Ok(HubClient::new(&config, PRODUCT, guarded)?)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().expect("requests").clone()
    }
}

fn service_token() -> String {
    format!("sbsvc_{}", Uuid::new_v4().simple())
}

fn erasure_id() -> Uuid {
    Uuid::parse_str(ERASURE).expect("uuid")
}

#[tokio::test]
async fn erasure_completion_posts_the_contract_request() -> TestResult {
    let hub = MockHub::start(&[204]).await?;
    let token = service_token();
    hub.client(&token)?
        .report_erasure_completed(erasure_id())
        .await?;
    assert_eq!(
        hub.requests(),
        vec![Recorded {
            method: "POST".to_owned(),
            path: format!("/api/platform/v1/erasures/{ERASURE}/completion"),
            authorization: Some(format!("Bearer {token}")),
            idempotency_key: Some(ERASURE.to_owned()),
            body: json!({"productId": PRODUCT}),
        }]
    );
    Ok(())
}

#[tokio::test]
async fn a_repeated_erasure_completion_sends_the_same_idempotency_key() -> TestResult {
    let hub = MockHub::start(&[204, 204]).await?;
    let client = hub.client(&service_token())?;
    client.report_erasure_completed(erasure_id()).await?;
    client.report_erasure_completed(erasure_id()).await?;
    let requests = hub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests.first(), requests.get(1));
    Ok(())
}

#[tokio::test]
async fn erasure_completion_maps_hub_failures() -> TestResult {
    let hub = MockHub::start(&[503, 404]).await?;
    let client = hub.client(&service_token())?;
    assert_eq!(
        client.report_erasure_completed(erasure_id()).await,
        Err(HubError::Unavailable)
    );
    assert_eq!(
        client.report_erasure_completed(erasure_id()).await,
        Err(HubError::Rejected {
            status: 404,
            code: Some("erasureUnknown".to_owned()),
        })
    );
    Ok(())
}
