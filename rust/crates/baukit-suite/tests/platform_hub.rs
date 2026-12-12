#![cfg(test)]
#![cfg(feature = "platform")]
use axum::{
    Json, Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use baukit_auth::client_auth::ClientAuth;
use baukit_config::{
    BaukitConfig, ConfigLoader, Environment, LiveSecret, PollOutcome, Secret, Validate,
};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_resilience::ManualClock;
use baukit_suite::platform::*;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RESPONSES: &str = include_str!("../../../../fixtures/platform-api/v1/responses.json");
const ENVELOPES: &str = include_str!("../../../../fixtures/platform-events/v1/envelopes.json");
const TOKEN_PATH: &str = "/realms/suite/protocol/openid-connect/token";
const SECRET: &str = "recorded-client-secret";
const SUBJECT: &str = "suite-dev|alice";
const RESERVATION: &str = "018f1234-5678-7abc-8def-012345678901";
const ORGANIZATION: &str = "018f1234-5678-7abc-8def-012345678901";

fn recorded(name: &str) -> (u16, Value) {
    let responses: Value = serde_json::from_str(RESPONSES).expect("recorded responses");
    let entry = &responses["responses"][name];
    let status = entry["status"].as_u64().expect("status");
    (
        u16::try_from(status).expect("status"),
        entry["body"].clone(),
    )
}

fn recorded_request(name: &str) -> Value {
    let fixture: Value = serde_json::from_str(RESPONSES).expect("recorded responses");
    fixture["requests"][name]["body"].clone()
}

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    query: Option<String>,
    authorization: Option<String>,
    idempotency_key: Option<String>,
    body: Option<Value>,
}

#[derive(Default)]
struct HubState {
    script: Mutex<VecDeque<(u16, Value)>>,
    requests: Mutex<Vec<Recorded>>,
    tokens: Mutex<VecDeque<(u16, Value)>>,
    token_forms: Mutex<Vec<String>>,
}
impl HubState {
    fn script(&self, names: &[&str]) {
        self.script
            .lock()
            .expect("script")
            .extend(names.iter().map(|name| recorded(name)));
    }
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("requests").clone()
    }
    fn token_calls(&self) -> usize {
        self.token_forms.lock().expect("forms").len()
    }
}

fn respond(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).expect("status"), Json(body)).into_response()
}

async fn token(State(state): State<Arc<HubState>>, body: Bytes) -> Response {
    state
        .token_forms
        .lock()
        .expect("forms")
        .push(String::from_utf8(body.to_vec()).expect("form"));
    let issued = state.token_forms.lock().expect("forms").len();
    let (status, mut body) = state
        .tokens
        .lock()
        .expect("tokens")
        .pop_front()
        .unwrap_or_else(|| recorded("token"));
    if status == 200 {
        body["access_token"] = json!(format!("recorded-platform-token-{issued}"));
    }
    respond(status, body)
}

async fn platform(State(state): State<Arc<HubState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 64 * 1024).await.expect("body");
    state.requests.lock().expect("requests").push(Recorded {
        method: parts.method.to_string(),
        path: parts.uri.path().to_owned(),
        query: parts.uri.query().map(str::to_owned),
        authorization: parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        idempotency_key: parts
            .headers
            .get("idempotency-key")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: (!body.is_empty()).then(|| serde_json::from_slice(&body).expect("json body")),
    });
    let (status, body) = state
        .script
        .lock()
        .expect("script")
        .pop_front()
        .unwrap_or((500, json!({})));
    respond(status, body)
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
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let state = Arc::new(HubState::default());
        let app = Router::new()
            .route(TOKEN_PATH, post(token))
            .fallback(platform)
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
    fn config(&self) -> HubClientConfig {
        HubClientConfig {
            api_url: format!("{}/api", self.base),
            token: None,
            token_url: Some(format!("{}{TOKEN_PATH}", self.base)),
            client_id: None,
            client_auth: Some(secret_post(SECRET)),
        }
    }
    fn static_config(&self, token: &str) -> HubClientConfig {
        HubClientConfig {
            api_url: format!("{}/api", self.base),
            token: Some(LiveSecret::fixed(Secret::new(token.into()))),
            ..HubClientConfig::default()
        }
    }
    fn client(&self, product_id: &str) -> Result<Arc<HubClient>, Box<dyn std::error::Error>> {
        Ok(Arc::new(HubClient::new(
            &self.config(),
            product_id,
            guarded()?,
        )?))
    }
    fn clocked_client(
        &self,
        product_id: &str,
    ) -> Result<(Arc<ClockedHub>, Arc<ManualClock>), Box<dyn std::error::Error>> {
        let clock = Arc::new(ManualClock::new());
        let client = HubClient::with_clock(
            &self.config(),
            product_id,
            guarded()?,
            Arc::new(Arc::<ManualClock>::clone(&clock)),
        )?;
        Ok((Arc::new(client), clock))
    }
}

fn secret_post(secret: &str) -> ClientAuth {
    ClientAuth::ClientSecretPost {
        client_secret: LiveSecret::fixed(Secret::new(secret.to_owned())),
    }
}

type ClockedHub = HubClient<Arc<ManualClock>>;

fn guarded() -> Result<GuardedClient, Box<dyn std::error::Error>> {
    Ok(GuardedClient::new(
        "hub",
        EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .with_error_body_limit(16 * 1024)?,
    )?)
}

fn reservation_id() -> Uuid {
    Uuid::parse_str(RESERVATION).expect("uuid")
}

#[test]
fn credit_balance_needs_the_bucketed_shape() {
    let before_c21 = json!({
        "suiteSubject": SUBJECT,
        "wallet": "hebkit",
        "available": 10,
        "revision": 0,
        "pools": [],
        "grant": {"granted": 0, "used": 0, "available": 0},
        "packs": [{"remaining": 10, "expiresAt": 1_795_392_000}]
    });
    assert!(serde_json::from_value::<CreditBalance>(before_c21).is_err());
    let expiring = json!({
        "suiteSubject": SUBJECT,
        "wallet": "heldengang",
        "revision": 3,
        "total": 160,
        "grant": {"available": 110, "expiresAt": 1_780_272_000},
        "packs": [{"available": 50, "expiresAt": 1_804_636_800}]
    });
    let balance: CreditBalance = serde_json::from_value(expiring).expect("bucketed balance");
    assert_eq!(balance.grant.expires_at, Some(1_780_272_000));
    assert_eq!(
        balance.total,
        balance.grant.available + balance.packs[0].available
    );
}

#[tokio::test]
async fn hub_credits_round_trip_recorded_responses() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("hebkit")?);
    hub.state.script(&[
        "creditBalance",
        "reservationPending",
        "reservationSettled",
        "reservationReleased",
    ]);

    let balance = credits.balance(SUBJECT).await?;
    assert_eq!(
        balance,
        serde_json::from_value(recorded("creditBalance").1)?
    );
    assert_eq!(balance.total, 10);
    assert_eq!(
        balance.grant,
        CreditGrant {
            available: 0,
            expires_at: None
        }
    );
    assert_eq!(
        balance.packs,
        vec![CreditPack {
            available: 10,
            expires_at: 1_795_392_000
        }]
    );

    assert_eq!(
        credits.reserve(SUBJECT, 0, "free-action").await?,
        CreditHold::Free
    );
    let CreditHold::Reserved(held) = credits.reserve(SUBJECT, 4, "job-1").await? else {
        return Err("paid action must reserve".into());
    };
    assert_eq!(held.status, ReservationStatus::Pending);
    assert_eq!(held.charged, None);
    let settled = credits.settle(held.id, 9).await?;
    assert_eq!(settled.status, ReservationStatus::Settled);
    assert_eq!(settled.charged, Some(4));
    let released_id = Uuid::parse_str("018f1234-5678-7abc-8def-012345678902")?;
    let released = credits.release(released_id).await?;
    assert_eq!(released.status, ReservationStatus::Released);

    assert_recorded_credit_calls(&hub);
    Ok(())
}

fn assert_recorded_credit_calls(hub: &MockHub) {
    let requests = hub.state.requests();
    let calls: Vec<_> = requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str(), r.body.clone()))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("GET", "/api/platform/v1/credits/suite-dev%7Calice", None),
            (
                "POST",
                "/api/platform/v1/credits/reservations",
                Some(json!({"suiteSubject": SUBJECT, "amount": 4, "idempotencyKey": "job-1"}))
            ),
            (
                "POST",
                "/api/platform/v1/credits/reservations/018f1234-5678-7abc-8def-012345678901/settle",
                Some(json!({"actualAmount": 9}))
            ),
            (
                "POST",
                "/api/platform/v1/credits/reservations/018f1234-5678-7abc-8def-012345678902/release",
                Some(json!({}))
            ),
        ]
    );
    assert!(
        requests
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer recorded-platform-token-1"))
    );
    assert_eq!(
        hub.state.token_calls(),
        1,
        "one cached token serves every call"
    );
    let form = hub.state.token_forms.lock().expect("forms")[0].clone();
    assert_eq!(
        form,
        format!("grant_type=client_credentials&client_id=platform-hebkit&client_secret={SECRET}")
    );
}

#[tokio::test]
async fn hub_credit_error_codes_map_to_typed_errors() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("hebkit")?);
    for (name, expected) in [
        ("creditsInsufficient", CreditsError::Insufficient),
        (
            "creditsIdempotencyConflict",
            CreditsError::IdempotencyConflict,
        ),
        (
            "creditsReservationExpired",
            CreditsError::ReservationExpired,
        ),
        (
            "creditsReservationNotFound",
            CreditsError::ReservationNotFound,
        ),
        ("creditsWalletUnknown", CreditsError::WalletUnknown),
        ("creditsAmountInvalid", CreditsError::AmountInvalid),
        (
            "creditsIdempotencyKeyInvalid",
            CreditsError::IdempotencyKeyInvalid,
        ),
        ("creditsUnavailable", CreditsError::Unavailable),
        ("subjectNotFound", CreditsError::SubjectNotFound),
        ("accountInactive", CreditsError::AccountInactive),
        (
            "scopeMissing",
            CreditsError::Hub(HubError::Rejected {
                status: 403,
                code: Some("platform_scope_missing".into()),
            }),
        ),
    ] {
        for call in 0..3 {
            hub.state.script(&[name]);
            let result = match call {
                0 => credits.reserve(SUBJECT, 4, "job-1").await.map(|_| ()),
                1 => credits.settle(reservation_id(), 1).await.map(|_| ()),
                _ => credits.balance(SUBJECT).await.map(|_| ()),
            };
            assert_eq!(result, Err(expected.clone()), "{name} call {call}");
        }
    }
    assert_eq!(hub.state.token_calls(), 1);
    Ok(())
}

#[tokio::test]
async fn hub_credits_reject_another_wallet_or_subject() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("eigenruhe")?);
    let invalid = CreditsError::Hub(HubError::InvalidResponse);
    hub.state.script(&["creditBalance", "reservationPending"]);
    assert_eq!(credits.balance(SUBJECT).await, Err(invalid.clone()));
    assert_eq!(
        credits.reserve(SUBJECT, 4, "job-1").await,
        Err(invalid.clone())
    );
    let credits = HubCredits::new(hub.client("hebkit")?);
    hub.state.script(&["creditBalance", "reservationPending"]);
    assert_eq!(credits.balance("suite-dev|bob").await, Err(invalid.clone()));
    assert_eq!(
        credits.reserve(SUBJECT, 5, "job-1").await,
        Err(invalid),
        "a reservation for another amount is not this request's reservation"
    );
    Ok(())
}

#[tokio::test]
async fn hub_client_refreshes_once_after_401() -> TestResult {
    let hub = MockHub::start().await?;
    let (client, clock) = hub.clocked_client("hebkit")?;
    let credits = HubCredits::new(client);
    hub.state.script(&["unauthenticated", "creditBalance"]);
    credits.balance(SUBJECT).await?;
    let requests = hub.state.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer recorded-platform-token-1")
    );
    assert_eq!(
        requests[1].authorization.as_deref(),
        Some("Bearer recorded-platform-token-2")
    );

    hub.state.script(&["unauthenticated"]);
    assert_eq!(
        credits.balance(SUBJECT).await,
        Err(CreditsError::Hub(HubError::Unauthorized))
    );
    assert_eq!(
        (hub.state.requests().len(), hub.state.token_calls()),
        (3, 2),
        "within the token cooldown a 401 is not retried with the same token"
    );

    clock.advance(TOKEN_FAILURE_COOLDOWN);
    hub.state.script(&["unauthenticated", "unauthenticated"]);
    assert_eq!(
        credits.balance(SUBJECT).await,
        Err(CreditsError::Hub(HubError::Unauthorized))
    );
    assert_eq!(hub.state.requests().len(), 5, "only one retry per call");
    assert_eq!(hub.state.token_calls(), 3);
    Ok(())
}

#[tokio::test]
async fn non_idempotent_posts_are_not_replayed_after_401() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("hebkit")?);
    hub.state.script(&["unauthenticated", "reservationSettled"]);
    assert_eq!(
        credits.settle(reservation_id(), 1).await,
        Err(CreditsError::Hub(HubError::Unauthorized))
    );
    assert_eq!(
        hub.state.requests().len(),
        1,
        "a settle may already be applied"
    );
    assert_eq!(hub.state.token_calls(), 1);
    Ok(())
}

#[tokio::test]
async fn posts_with_an_idempotency_key_are_replayed_once_after_401() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("hebkit")?);
    hub.state.script(&["unauthenticated", "reservationPending"]);
    assert!(matches!(
        credits.reserve(SUBJECT, 4, "job-1").await?,
        CreditHold::Reserved(_)
    ));
    let requests = hub.state.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.idempotency_key.as_deref(), Some("job-1"));
    }
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(hub.state.token_calls(), 2);
    Ok(())
}

#[test]
fn hub_requests_reject_invalid_idempotency_keys() {
    let request = HubRequest::post(&["credits", "reservations"], &json!({})).expect("request");
    assert_eq!(
        request.clone().with_idempotency_key("").err(),
        Some(HubError::InvalidResponse)
    );
    assert_eq!(
        request.with_idempotency_key("line\nbreak").err(),
        Some(HubError::InvalidResponse)
    );
}

#[tokio::test]
async fn concurrent_first_calls_share_one_token_request() -> TestResult {
    let hub = MockHub::start().await?;
    let credits = HubCredits::new(hub.client("hebkit")?);
    let calls = 20;
    hub.state.script(&vec!["creditBalance"; calls]);
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..calls {
        let credits = credits.clone();
        tasks.spawn(async move { credits.balance(SUBJECT).await });
    }
    while let Some(result) = tasks.join_next().await {
        result??;
    }
    assert_eq!(hub.state.token_calls(), 1);
    Ok(())
}

#[tokio::test]
async fn hub_client_refreshes_tokens_before_expiry() -> TestResult {
    let hub = MockHub::start().await?;
    let (_, mut short) = recorded("token");
    short["expires_in"] = json!(2);
    hub.state
        .tokens
        .lock()
        .expect("tokens")
        .extend([(200, short.clone()), (200, short)]);
    let credits = HubCredits::new(hub.client("hebkit")?);
    hub.state
        .script(&["creditBalance", "creditBalance", "creditBalance"]);
    credits.balance(SUBJECT).await?;
    credits.balance(SUBJECT).await?;
    assert_eq!(hub.state.token_calls(), 1);
    // A two-second token is replaced after half its lifetime.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    credits.balance(SUBJECT).await?;
    assert_eq!(hub.state.token_calls(), 2);
    assert_eq!(
        hub.state.requests()[2].authorization.as_deref(),
        Some("Bearer recorded-platform-token-2")
    );
    Ok(())
}

#[tokio::test]
async fn hub_client_reports_rejected_credentials_without_the_secret() -> TestResult {
    let hub = MockHub::start().await?;
    hub.state.tokens.lock().expect("tokens").push_back((
        401,
        json!({"error": "unauthorized_client", "error_description": "Invalid client or Invalid client credentials"}),
    ));
    hub.state
        .tokens
        .lock()
        .expect("tokens")
        .push_back((400, json!({"error": "invalid_client"})));
    let (client, clock) = hub.clocked_client("hebkit")?;
    let credits = HubCredits::new(Arc::clone(&client));
    let unauthorized = Err(CreditsError::Hub(HubError::Unauthorized));
    assert_eq!(credits.balance(SUBJECT).await, unauthorized);
    assert_eq!(
        credits.balance(SUBJECT).await,
        Err(CreditsError::Unavailable),
        "a failed token request cools down instead of retrying per call"
    );
    assert_eq!(hub.state.token_calls(), 1);
    clock.advance(TOKEN_FAILURE_COOLDOWN);
    assert_eq!(credits.balance(SUBJECT).await, unauthorized);
    assert_eq!(hub.state.token_calls(), 2);
    assert!(hub.state.requests().is_empty());
    let config = hub.config();
    assert!(!format!("{config:?}").contains(SECRET));
    assert!(!format!("{unauthorized:?}").contains(SECRET));
    Ok(())
}

#[tokio::test]
async fn hub_client_settings_are_validated() -> TestResult {
    let hub = MockHub::start().await?;
    let mut config = hub.config();
    assert!(config.validate().is_ok());
    let plain = GuardedClient::new(
        "hub",
        EgressOptions::default().with_policy(AddressPolicy::AllowLoopback),
    )?;
    assert!(
        HubClient::new(&config, "hebkit", plain).is_err(),
        "error bodies are required for typed hub errors"
    );
    assert!(HubClient::new(&config, "", guarded()?).is_err());
    config.client_id = Some("custom-client".into());
    assert!(HubClient::new(&config, "hebkit", guarded()?).is_ok());
    for broken in [
        HubClientConfig {
            api_url: "https://user:pass@hub.example".into(),
            ..hub.config()
        },
        HubClientConfig {
            token_url: Some("https://hub.example/token#fragment".into()),
            ..hub.config()
        },
        HubClientConfig {
            token_url: None,
            ..hub.config()
        },
        HubClientConfig {
            client_auth: Some(secret_post("")),
            ..hub.config()
        },
        HubClientConfig {
            client_auth: Some(ClientAuth::None),
            ..hub.config()
        },
        HubClientConfig {
            client_auth: None,
            ..hub.config()
        },
        HubClientConfig {
            client_id: Some(" padded".into()),
            ..hub.config()
        },
    ] {
        assert!(broken.validate().is_err());
    }
    Ok(())
}

fn placeholder_service_token() -> String {
    format!("sbsvc_{}", Uuid::new_v4().simple())
}

#[tokio::test]
async fn static_service_token_is_the_bearer_without_a_token_request() -> TestResult {
    let hub = MockHub::start().await?;
    let token = placeholder_service_token();
    let client = Arc::new(HubClient::new(
        &hub.static_config(&token),
        "hebkit",
        guarded()?,
    )?);
    let credits = HubCredits::new(client);
    hub.state.script(&["creditBalance", "creditBalance"]);
    credits.balance(SUBJECT).await?;
    credits.balance(SUBJECT).await?;
    let bearer = format!("Bearer {token}");
    let requests = hub.state.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.authorization.as_deref() == Some(bearer.as_str()))
    );
    assert_eq!(hub.state.token_calls(), 0);
    Ok(())
}

#[tokio::test]
async fn a_rotated_service_token_is_the_next_bearer() -> TestResult {
    let hub = MockHub::start().await?;
    let directory = tempfile::TempDir::new()?;
    let token_file = directory.path().join("HUB_APP__TOKEN");
    std::fs::write(&token_file, "sbsvc_old")?;
    std::fs::write(
        directory.path().join("HUB_APP__API_URL"),
        format!("{}/api", hub.base),
    )?;
    let (config, reloader): (BaukitConfig<HubClientConfig>, _) =
        ConfigLoader::new("hub-app", Environment::Production)?
            .secrets_dir(directory.path())
            .load_reloadable()?;
    let client = HubClient::new(&config.product, "hebkit", guarded()?)?;
    let credits = HubCredits::new(Arc::new(client));
    hub.state.script(&["creditBalance", "creditBalance"]);
    for token in ["sbsvc_old", "sbsvc_new"] {
        std::fs::write(&token_file, token)?;
        let changed = matches!(reloader.poll(), PollOutcome::Changed(_));
        assert_eq!(changed, token == "sbsvc_new");
        credits.balance(SUBJECT).await?;
        let bearer = hub.state.requests().pop().and_then(|r| r.authorization);
        assert_eq!(bearer, Some(format!("Bearer {token}")));
    }
    Ok(())
}

#[tokio::test]
async fn static_service_token_maps_401_to_unauthorized_without_retry() -> TestResult {
    let hub = MockHub::start().await?;
    let token = placeholder_service_token();
    let client = Arc::new(HubClient::new(
        &hub.static_config(&token),
        "hebkit",
        guarded()?,
    )?);
    let credits = HubCredits::new(client);
    hub.state.script(&["unauthenticated", "creditBalance"]);
    let unauthorized = Err(CreditsError::Hub(HubError::Unauthorized));
    assert_eq!(credits.balance(SUBJECT).await, unauthorized);
    assert_eq!(
        hub.state.requests().len(),
        1,
        "a static token is not retried"
    );
    assert_eq!(hub.state.token_calls(), 0);
    assert!(!format!("{unauthorized:?}").contains(&token));
    assert!(!format!("{:?}", hub.static_config(&token)).contains(&token));
    Ok(())
}

#[tokio::test]
async fn hub_client_requires_exactly_one_credential_mode() -> TestResult {
    let hub = MockHub::start().await?;
    let token = placeholder_service_token();
    assert!(hub.static_config(&token).validate().is_ok());
    assert!(HubClient::new(&hub.static_config(&token), "hebkit", guarded()?).is_ok());
    let both = HubClientConfig {
        token: Some(LiveSecret::fixed(Secret::new(token.clone()))),
        ..hub.config()
    };
    let neither = HubClientConfig {
        api_url: format!("{}/api", hub.base),
        ..HubClientConfig::default()
    };
    let empty_token = hub.static_config("");
    let token_with_client_id = HubClientConfig {
        client_id: Some("custom-client".into()),
        ..hub.static_config(&token)
    };
    let padded_token = hub.static_config(&format!(" {token}"));
    for broken in [
        both,
        neither,
        empty_token,
        token_with_client_id,
        padded_token,
    ] {
        assert!(broken.validate().is_err());
        assert!(HubClient::new(&broken, "hebkit", guarded()?).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn organization_summary_reads_recorded_responses() -> TestResult {
    let hub = MockHub::start().await?;
    let id = Uuid::parse_str(ORGANIZATION)?;
    let organizations = HubOrganizations::new(hub.client("laufbefund")?);
    hub.state.script(&[
        "organizationSummary",
        "organizationSummaryWithoutName",
        "organizationNotFound",
        "creditsUnavailable",
    ]);
    let summary = organizations.summary(id).await?;
    assert_eq!(
        summary,
        OrganizationSummary {
            organization_id: id,
            name: Some("Summary".into()),
            status: OrganizationStatus::Active,
            product_id: "laufbefund".into(),
            tier: "professional".into(),
            features: Vec::new(),
            paid_quantity: Some(4),
            assigned_seats: 1,
            revision: 1,
            sso_connection_active: true,
            directory_sync_active: false,
        }
    );
    let older = organizations.summary(id).await?;
    assert_eq!(older.name, None);
    assert_eq!(
        older,
        OrganizationSummary {
            name: None,
            sso_connection_active: false,
            ..summary
        }
    );
    assert_eq!(
        organizations.summary(id).await,
        Err(OrganizationError::NotFound)
    );
    assert_eq!(
        organizations.summary(id).await,
        Err(OrganizationError::Unavailable)
    );
    assert_eq!(
        hub.state.requests()[0].path,
        format!("/api/platform/v1/organizations/{ORGANIZATION}")
    );

    let (_, mut unlimited) = recorded("organizationSummary");
    unlimited["paidQuantity"] = Value::Null;
    hub.state
        .script
        .lock()
        .expect("script")
        .push_back((200, unlimited));
    assert_eq!(organizations.summary(id).await?.paid_quantity, None);

    let foreign = HubOrganizations::new(hub.client("hebkit")?);
    hub.state
        .script(&["organizationSummary", "organizationSummary"]);
    let invalid = Err(OrganizationError::Hub(HubError::InvalidResponse));
    assert_eq!(foreign.summary(id).await, invalid);
    assert_eq!(organizations.summary(Uuid::new_v4()).await, invalid);
    Ok(())
}

#[tokio::test]
async fn organization_members_page_through_recorded_responses() -> TestResult {
    let hub = MockHub::start().await?;
    let id = Uuid::parse_str(ORGANIZATION)?;
    let organizations = HubOrganizations::new(hub.client("laufbefund")?);
    hub.state.script(&[
        "organizationMembersFirstPage",
        "organizationMembersLastPage",
    ]);
    let mut cursor = None;
    let mut members = Vec::new();
    loop {
        let page = organizations.members(id, cursor.as_deref()).await?;
        members.extend(page.items);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let member = |subject: &str, role| OrganizationMember {
        suite_subject: subject.into(),
        account_role: role,
    };
    assert_eq!(
        members,
        vec![
            member("suite-dev|alice", OrganizationRole::Owner),
            member("suite-dev|bob", OrganizationRole::Member),
            member("suite-dev|carol", OrganizationRole::Billing),
        ]
    );
    let requests = hub.state.requests();
    let path = format!("/api/platform/v1/organizations/{ORGANIZATION}/members");
    let calls: Vec<_> = requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.clone(), r.query.as_deref()))
        .collect();
    assert_eq!(
        calls,
        vec![
            ("GET", path.clone(), Some("product=laufbefund")),
            (
                "GET",
                path,
                Some("product=laufbefund&cursor=c2VhdHMtcGFnZS0y")
            ),
        ]
    );
    assert!(
        requests
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer recorded-platform-token-1"))
    );
    assert_eq!(hub.state.token_calls(), 1, "both pages share one token");
    Ok(())
}

#[tokio::test]
async fn organization_members_map_hub_errors() -> TestResult {
    let hub = MockHub::start().await?;
    let id = Uuid::parse_str(ORGANIZATION)?;
    let organizations = HubOrganizations::new(hub.client("laufbefund")?);
    hub.state.script(&[
        "organizationNotFound",
        "invalidPagination",
        "creditsUnavailable",
    ]);
    assert_eq!(
        organizations.members(id, None).await,
        Err(OrganizationError::NotFound)
    );
    assert_eq!(
        organizations.members(id, Some("forged")).await,
        Err(OrganizationError::Hub(HubError::Rejected {
            status: 400,
            code: Some("invalid_pagination".into()),
        }))
    );
    assert_eq!(
        organizations.members(id, None).await,
        Err(OrganizationError::Unavailable)
    );
    hub.state.script.lock().expect("script").push_back((
        200,
        json!({"items": [{"suiteSubject": SUBJECT, "accountRole": "guest"}]}),
    ));
    assert_eq!(
        organizations.members(id, None).await,
        Err(OrganizationError::Hub(HubError::InvalidResponse))
    );
    Ok(())
}

#[tokio::test]
async fn subject_organizations_page_through_recorded_responses() -> TestResult {
    let hub = MockHub::start().await?;
    let organizations = HubOrganizations::new(hub.client("hebkit")?);
    hub.state.script(&[
        "subjectOrganizationsFirstPage",
        "subjectOrganizationsLastPage",
        "subjectOrganizationsEmpty",
    ]);
    let mut cursor = None;
    let mut listed = Vec::new();
    loop {
        let page = organizations
            .organizations_for_subject(SUBJECT, cursor.as_deref())
            .await?;
        listed.extend(page.items);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let item = |id: &str, role| -> Result<SubjectOrganization, uuid::Error> {
        Ok(SubjectOrganization {
            organization_id: Uuid::parse_str(id)?,
            account_role: role,
        })
    };
    assert_eq!(
        listed,
        vec![
            item(ORGANIZATION, OrganizationRole::Owner)?,
            item(
                "018f1234-5678-7abc-8def-012345678902",
                OrganizationRole::Member
            )?,
            item(
                "018f1234-5678-7abc-8def-012345678903",
                OrganizationRole::Admin
            )?,
        ]
    );
    let empty = organizations
        .organizations_for_subject("suite-dev|nobody", None)
        .await?;
    assert_eq!(
        empty,
        SubjectOrganizationPage {
            items: Vec::new(),
            next_cursor: None,
        }
    );
    let requests = hub.state.requests();
    let calls: Vec<_> = requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str(), r.query.as_deref()))
        .collect();
    let path = "/api/platform/v1/accounts/suite-dev%7Calice/organizations";
    assert_eq!(
        calls,
        vec![
            ("GET", path, Some("product=hebkit")),
            ("GET", path, Some("product=hebkit&cursor=b3Jncy1wYWdlLTI")),
            (
                "GET",
                "/api/platform/v1/accounts/suite-dev%7Cnobody/organizations",
                Some("product=hebkit")
            ),
        ]
    );
    assert_eq!(hub.state.token_calls(), 1, "all pages share one token");
    Ok(())
}

#[tokio::test]
async fn subject_organizations_map_hub_errors() -> TestResult {
    let hub = MockHub::start().await?;
    let organizations = HubOrganizations::new(hub.client("hebkit")?);
    hub.state.script(&[
        "unauthenticated",
        "unauthenticated",
        "scopeMissing",
        "productMismatch",
        "invalidPagination",
        "creditsUnavailable",
    ]);
    assert_eq!(
        organizations.organizations_for_subject(SUBJECT, None).await,
        Err(OrganizationError::Hub(HubError::Unauthorized))
    );
    let rejected = |status, code: &str| {
        Err(OrganizationError::Hub(HubError::Rejected {
            status,
            code: Some(code.into()),
        }))
    };
    assert_eq!(
        organizations.organizations_for_subject(SUBJECT, None).await,
        rejected(403, "platform_scope_missing")
    );
    assert_eq!(
        organizations.organizations_for_subject(SUBJECT, None).await,
        rejected(403, "platform_product_mismatch")
    );
    assert_eq!(
        organizations
            .organizations_for_subject(SUBJECT, Some("forged"))
            .await,
        rejected(400, "invalid_pagination")
    );
    assert_eq!(
        organizations.organizations_for_subject(SUBJECT, None).await,
        Err(OrganizationError::Unavailable)
    );
    hub.state.script.lock().expect("script").push_back((
        200,
        json!({"items": [{"organizationId": "not-a-uuid", "accountRole": "owner"}]}),
    ));
    assert_eq!(
        organizations.organizations_for_subject(SUBJECT, None).await,
        Err(OrganizationError::Hub(HubError::InvalidResponse))
    );
    Ok(())
}

#[tokio::test]
async fn hub_client_refreshes_once_after_401_with_a_query() -> TestResult {
    let hub = MockHub::start().await?;
    let (client, clock) = hub.clocked_client("laufbefund")?;
    let query = [("product", "laufbefund"), ("cursor", "a+b/c=")];
    hub.state
        .script(&["unauthenticated", "organizationMembersLastPage"]);
    let page: OrganizationMemberPage = client
        .get_json_with_query(&["organizations", ORGANIZATION, "members"], &query)
        .await?;
    assert_eq!(page.next_cursor, None);
    let requests = hub.state.requests();
    assert_eq!(requests.len(), 2);
    for (request, token) in requests.iter().zip(["1", "2"]) {
        assert_eq!(
            request.query.as_deref(),
            Some("product=laufbefund&cursor=a%2Bb%2Fc%3D")
        );
        assert_eq!(
            request.authorization.as_deref(),
            Some(format!("Bearer recorded-platform-token-{token}").as_str())
        );
    }

    clock.advance(TOKEN_FAILURE_COOLDOWN);
    hub.state.script(&["unauthenticated", "unauthenticated"]);
    let result: Result<OrganizationMemberPage, _> = client
        .get_json_with_query(&["organizations", ORGANIZATION, "members"], &query)
        .await;
    assert_eq!(result.err(), Some(HubError::Unauthorized));
    assert_eq!(hub.state.requests().len(), 4, "only one retry per call");
    assert_eq!(hub.state.token_calls(), 3);
    Ok(())
}

#[tokio::test]
async fn get_json_sends_no_query() -> TestResult {
    let hub = MockHub::start().await?;
    let client = hub.client("laufbefund")?;
    hub.state
        .script(&["organizationSummary", "organizationSummary"]);
    let plain: Value = client.get_json(&["organizations", ORGANIZATION]).await?;
    let empty: Value = client
        .get_json_with_query(&["organizations", ORGANIZATION], &[])
        .await?;
    assert_eq!(plain, empty);
    let requests = hub.state.requests();
    assert!(requests.iter().all(|r| r.query.is_none()));
    assert_eq!(requests[0].path, requests[1].path);
    Ok(())
}

#[tokio::test]
async fn zero_cost_credits_accept_free_actions_and_refuse_paid_ones() -> TestResult {
    let config = PlatformConfig {
        product_id: "hebkit".into(),
        ..PlatformConfig::default()
    };
    let credits = config.credits(None)?;
    assert_eq!(credits.reserve(SUBJECT, 0, "free").await?, CreditHold::Free);
    assert_eq!(
        credits.reserve(SUBJECT, 1, "paid").await,
        Err(CreditsError::WalletUnknown)
    );
    assert_eq!(
        credits
            .reserve(SUBJECT, MAX_CREDIT_AMOUNT + 1, "huge")
            .await,
        Err(CreditsError::AmountInvalid)
    );
    assert_eq!(
        credits.settle(reservation_id(), 0).await,
        Err(CreditsError::ReservationNotFound)
    );
    assert_eq!(
        credits.release(reservation_id()).await,
        Err(CreditsError::ReservationNotFound)
    );
    let balance = credits.balance(SUBJECT).await?;
    assert_eq!((balance.wallet.as_str(), balance.total), ("hebkit", 0));
    assert_eq!(balance.grant, CreditGrant::default());
    assert!(balance.packs.is_empty());
    Ok(())
}

#[tokio::test]
async fn hub_mode_credits_require_a_matching_hub_client() -> TestResult {
    let hub = MockHub::start().await?;
    let config = PlatformConfig {
        hub_issuer: Some("https://hub.example".into()),
        jwks_url: Some("https://hub.example/keys".into()),
        product_id: "hebkit".into(),
        source_app: "schluesselbund".into(),
        receiver_secret: Some(LiveSecret::fixed(Secret::new("receiver".into()))),
        ..PlatformConfig::default()
    };
    assert!(config.credits(None).is_err());
    assert!(config.credits(Some(hub.client("eigenruhe")?)).is_err());
    let credits = config.credits(Some(hub.client("hebkit")?))?;
    hub.state.script(&["creditBalance"]);
    assert_eq!(credits.balance(SUBJECT).await?.wallet, "hebkit");
    assert_eq!(credits.reserve(SUBJECT, 0, "free").await?, CreditHold::Free);
    assert_eq!(
        hub.state.requests().len(),
        1,
        "zero cost makes no ledger call"
    );
    Ok(())
}

#[test]
fn organization_and_credit_events_decode_with_their_owner() -> TestResult {
    let decoder = PlatformEventDecoder::new("schluesselbund".into(), None)?;
    let now = jiff::Timestamp::from_second(1_800_000_000)
        .ok()
        .ok_or("time")?;
    let envelopes: Vec<Value> = serde_json::from_str(ENVELOPES)?;
    let find = |kind: &str| {
        envelopes
            .iter()
            .find(|e| e["type"] == kind)
            .cloned()
            .ok_or("fixture")
    };
    let mut organization = find("schluesselbund.organization.updated")?;
    let event = decoder.decode(&serde_json::to_vec(&organization)?, now)?;
    assert_eq!(
        event.kind(),
        &PlatformEventKind::OrganizationUpdated(OrganizationUpdated {
            organization_id: Uuid::parse_str(ORGANIZATION)?,
            revision: 7,
        })
    );
    organization["userId"] = json!("suite|person-123");
    assert_eq!(
        decoder.decode(&serde_json::to_vec(&organization)?, now),
        Err(PlatformError::Invalid)
    );
    let credits = find("schluesselbund.credits.changed")?;
    let event = decoder.decode(&serde_json::to_vec(&credits)?, now)?;
    assert_eq!(
        event.kind(),
        &PlatformEventKind::CreditsChanged(CreditsChanged {
            suite_subject: "suite|person-123".into(),
            wallet: "hebkit".into(),
            revision: 4,
        })
    );
    Ok(())
}

#[tokio::test]
async fn platform_ticket_source_posts_the_subject_and_product() -> TestResult {
    let hub = MockHub::start().await?;
    let source = PlatformTicketSource::new(hub.client("hebkit")?);
    hub.state.script(&["entitlementTicket"]);
    let ticket = source.ticket(SUBJECT).await?;
    assert_eq!(
        Some(ticket.as_str()),
        recorded("entitlementTicket").1["ticket"].as_str()
    );
    let request = hub.state.requests().pop().ok_or("request")?;
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", "/api/platform/v1/entitlements/tickets")
    );
    assert_eq!(request.body, Some(recorded_request("entitlementTicket")));
    for (name, expected) in [
        ("subjectNotFound", EntitlementSourceError::NoEntitlements),
        ("accountInactive", EntitlementSourceError::NoEntitlements),
        ("creditsUnavailable", EntitlementSourceError::Unavailable),
        ("scopeMissing", EntitlementSourceError::Unavailable),
    ] {
        hub.state.script(&[name]);
        assert_eq!(source.ticket(SUBJECT).await, Err(expected), "{name}");
    }
    Ok(())
}
