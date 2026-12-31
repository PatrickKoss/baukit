//! The consent routes and the Global Privacy Control middleware over an in-memory store.
use crate::memory;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::FromRef,
    http::{Request, StatusCode},
    middleware,
    routing::get,
};
use baukit_auth::{
    AuthState, HasAuthState, IdentityVerifier, Principal, VerificationError, establish_principal,
};
use baukit_core::clock::{Clock, SystemClock};
use baukit_data_subject::consent::{
    ConsentDecision, ConsentOpenApi, ConsentService, ConsentSource, consent_routes,
    consent_routes_with_clock, record_global_privacy_control,
    record_global_privacy_control_with_clock,
};
use baukit_erasure::ErasureError;
use baukit_test::{SimClock, TraceCapture, assert_failure_logged_once, rejected_value_error};
use jiff::Timestamp;
use memory::{MemoryConsentStore, TestResult, policy};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use utoipa::OpenApi as _;

#[derive(Clone)]
struct TokenIsSubject;

impl IdentityVerifier for TokenIsSubject {
    async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        Ok(Principal::new(token))
    }
}

#[derive(Clone)]
struct AppState<C = SystemClock> {
    auth: AuthState<TokenIsSubject>,
    consent: ConsentService<MemoryConsentStore, C>,
}

impl<C: Clock> HasAuthState for AppState<C> {
    type Verifier = TokenIsSubject;

    fn auth_state(&self) -> &AuthState<TokenIsSubject> {
        &self.auth
    }
}

impl<C: Clock + Clone> FromRef<AppState<C>> for ConsentService<MemoryConsentStore, C> {
    fn from_ref(state: &AppState<C>) -> Self {
        state.consent.clone()
    }
}

fn app(store: &MemoryConsentStore) -> TestResult<Router> {
    let auth = AuthState::new(TokenIsSubject);
    let consent = ConsentService::new(store.clone(), policy()?);
    let state = AppState {
        auth: auth.clone(),
        consent: consent.clone(),
    };
    Ok(consent_routes::<AppState, MemoryConsentStore>()
        .route("/ping", get(|| async { "pong" }))
        .route_layer(middleware::from_fn_with_state(
            consent,
            record_global_privacy_control::<MemoryConsentStore>,
        ))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            auth,
            establish_principal::<TokenIsSubject>,
        )))
}

async fn send(
    app: &Router,
    method: &str,
    path: &str,
    caller: Option<&str>,
    gpc: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(caller) = caller {
        request = request.header("authorization", format!("Bearer {caller}"));
    }
    if let Some(gpc) = gpc {
        request = request.header("sec-gpc", gpc);
    }
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await?;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    Ok((status, value))
}

fn decision(decision: &str, version: &str) -> Option<Value> {
    Some(json!({"decision": decision, "policyVersion": version}))
}

#[tokio::test]
async fn routes_need_a_principal() -> TestResult {
    let app = app(&MemoryConsentStore::default())?;
    for (method, path, body) in [
        ("GET", "/me/consents", None),
        ("GET", "/me/consents/history", None),
        (
            "PUT",
            "/me/consents/analytics",
            decision("granted", "2026-12"),
        ),
    ] {
        let (status, body) = send(&app, method, path, None, None, body).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(body["error"]["code"], "unauthenticated");
    }
    Ok(())
}

#[tokio::test]
async fn a_second_principal_sees_none_of_the_first_ones_records() -> TestResult {
    let store = MemoryConsentStore::default();
    let app = app(&store)?;
    let (status, body) = send(
        &app,
        "PUT",
        "/me/consents/analytics",
        Some("alice"),
        None,
        decision("granted", "2026-12"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["purpose"], "analytics");
    assert_eq!(body[0]["decision"], "granted");
    assert_eq!(body[0]["source"], "user");

    let (status, body) = send(&app, "GET", "/me/consents", Some("bob"), None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["consents"], json!([]));
    let (_, body) = send(&app, "GET", "/me/consents/history", Some("bob"), None, None).await?;
    assert_eq!(body["records"], json!([]));

    let (_, body) = send(
        &app,
        "PUT",
        "/me/consents/analytics",
        Some("bob"),
        None,
        decision("withdrawn", "2026-12"),
    )
    .await?;
    assert_eq!(body.as_array().map(Vec::len), Some(1));
    let (_, body) = send(&app, "GET", "/me/consents", Some("alice"), None, None).await?;
    assert_eq!(body["consents"][0]["decision"], "granted");
    assert!(store.rows().iter().any(|(owner, _)| owner == "bob"));
    Ok(())
}

#[tokio::test]
async fn state_lists_the_policy_and_history_is_append_only() -> TestResult {
    let app = app(&MemoryConsentStore::default())?;
    send(
        &app,
        "PUT",
        "/me/consents/analytics",
        Some("alice"),
        None,
        decision("granted", "2026-12"),
    )
    .await?;
    send(
        &app,
        "PUT",
        "/me/consents/analytics",
        Some("alice"),
        None,
        decision("withdrawn", "2026-12"),
    )
    .await?;
    let (_, state) = send(&app, "GET", "/me/consents", Some("alice"), None, None).await?;
    assert_eq!(state["policyVersion"], "2026-12");
    assert_eq!(state["purposes"], json!(["analytics", "sale", "share"]));
    assert_eq!(state["exempt"], json!(["necessary"]));
    assert_eq!(state["consents"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["consents"][0]["decision"], "withdrawn");
    let (_, history) = send(
        &app,
        "GET",
        "/me/consents/history",
        Some("alice"),
        None,
        None,
    )
    .await?;
    let decisions: Vec<_> = history["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|record| record["decision"].clone())
        .collect();
    assert_eq!(decisions, [json!("granted"), json!("withdrawn")]);
    assert!(
        history["records"][0]["recordedAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
    Ok(())
}

#[tokio::test]
async fn policy_violations_map_to_stable_codes() -> TestResult {
    let store = MemoryConsentStore::default();
    let app = app(&store)?;
    let cases = [
        (
            "/me/consents/profiling",
            decision("granted", "2026-12"),
            StatusCode::NOT_FOUND,
            "consent_purpose_unknown",
        ),
        (
            "/me/consents/Not%20A%20Code",
            decision("granted", "2026-12"),
            StatusCode::NOT_FOUND,
            "consent_purpose_unknown",
        ),
        (
            "/me/consents/necessary",
            decision("withdrawn", "2026-12"),
            StatusCode::CONFLICT,
            "consent_purpose_exempt",
        ),
        (
            "/me/consents/analytics",
            decision("granted", "2025-01"),
            StatusCode::CONFLICT,
            "consent_policy_version_stale",
        ),
        (
            "/me/consents/analytics",
            decision("granted", "Version 1"),
            StatusCode::CONFLICT,
            "consent_policy_version_stale",
        ),
    ];
    for (path, body, status, code) in cases {
        let (actual, body) = send(&app, "PUT", path, Some("alice"), None, body).await?;
        assert_eq!(
            (actual, body["error"]["code"].as_str()),
            (status, Some(code)),
            "{path}"
        );
    }
    let (status, _) = send(
        &app,
        "PUT",
        "/me/consents/analytics",
        Some("alice"),
        None,
        Some(json!({"decision": "maybe", "policyVersion": "2026-12"})),
    )
    .await?;
    assert!(status.is_client_error());
    assert!(store.rows().is_empty());
    Ok(())
}

#[tokio::test]
async fn sec_gpc_records_an_opt_out_for_sale_and_share() -> TestResult {
    let store = MemoryConsentStore::default();
    let app = app(&store)?;
    let (status, state) = send(&app, "GET", "/me/consents", Some("alice"), Some("1"), None).await?;
    assert_eq!(status, StatusCode::OK);
    let consents = state["consents"].as_array().expect("consents");
    let purposes: Vec<_> = consents.iter().map(|c| c["purpose"].clone()).collect();
    assert_eq!(purposes, [json!("sale"), json!("share")]);
    assert!(
        consents
            .iter()
            .all(|c| c["decision"] == "withdrawn" && c["source"] == "global_privacy_control")
    );

    let (status, body) = send(
        &app,
        "PUT",
        "/me/consents/sale",
        Some("alice"),
        Some("1"),
        decision("granted", "2026-12"),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"]["code"],
        "consent_global_privacy_control_conflict"
    );
    let (status, _) = send(
        &app,
        "PUT",
        "/me/consents/sale",
        Some("alice"),
        None,
        decision("granted", "2026-12"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(store.rows().len(), 3);
    Ok(())
}

#[tokio::test]
async fn middleware_honours_gpc_on_other_routes() -> TestResult {
    let store = MemoryConsentStore::default();
    let app = app(&store)?;
    let (status, _) = send(&app, "GET", "/ping", None, Some("1"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(store.rows().is_empty());
    send(&app, "GET", "/ping", Some("alice"), Some("0"), None).await?;
    assert!(store.rows().is_empty());

    send(&app, "GET", "/ping", Some("alice"), Some("1"), None).await?;
    send(&app, "GET", "/ping", Some("alice"), Some("1"), None).await?;
    let rows = store.rows();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(owner, record)| owner == "alice"
        && record.decision == ConsentDecision::Withdrawn
        && record.source == ConsentSource::GlobalPrivacyControl));
    Ok(())
}

#[tokio::test]
async fn middleware_fails_closed_when_the_store_fails() -> TestResult {
    let store = MemoryConsentStore::default();
    store.fail_writes();
    let app = app(&store)?;
    let (status, body) = send(&app, "GET", "/ping", Some("alice"), Some("1"), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "unavailable");
    let (status, _) = send(&app, "GET", "/ping", Some("alice"), None, None).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_failed_store_logs_its_cause_once_and_without_the_value() -> TestResult {
    let store = MemoryConsentStore::default();
    store.fail_with(|| Box::new(rejected_value_error("a private note")));
    let app = app(&store)?;
    let capture = TraceCapture::install();
    let (status, _) = send(&app, "GET", "/ping", Some("alice"), Some("1"), None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_failure_logged_once(&capture, "a private note");
    Ok(())
}

#[tokio::test]
async fn an_erased_profile_gets_the_answer_of_the_fence() -> TestResult {
    let store = MemoryConsentStore::default();
    store.fail_with(|| Box::new(ErasureError::ProfileErased));
    let app = app(&store)?;
    let decision = json!({"decision": "granted", "policyVersion": "2026-12"});
    for (method, path, gpc, body) in [
        ("GET", "/ping", Some("1"), None),
        ("PUT", "/me/consents/analytics", None, Some(decision)),
    ] {
        let (status, body) = send(&app, method, path, Some("alice"), gpc, body).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], "profile_erased");
    }
    Ok(())
}

#[tokio::test]
async fn a_consent_route_outside_the_write_fence_is_a_fault_of_the_service() -> TestResult {
    let store = MemoryConsentStore::default();
    store.fail_with(|| Box::new(ErasureError::NoWriteFence));
    let app = app(&store)?;
    let decision = json!({"decision": "granted", "policyVersion": "2026-12"});
    let capture = TraceCapture::install();
    let path = "/me/consents/analytics";
    let (status, _) = send(&app, "PUT", path, Some("alice"), None, Some(decision)).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let errors = capture.log_lines();
    let errors: Vec<_> = errors
        .iter()
        .filter(|line| line["level"] == "ERROR")
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0]
            .to_string()
            .contains("fenced write outside a write fence")
    );
    Ok(())
}

fn sim_app(store: &MemoryConsentStore, clock: SimClock) -> TestResult<Router> {
    let auth = AuthState::new(TokenIsSubject);
    let consent = ConsentService::new(store.clone(), policy()?).with_clock(clock);
    let state = AppState {
        auth: auth.clone(),
        consent: consent.clone(),
    };
    let middleware_only = Router::new()
        .route("/ping", get(|| async { "pong" }))
        .route_layer(middleware::from_fn_with_state(
            consent,
            record_global_privacy_control_with_clock::<MemoryConsentStore, SimClock>,
        ));
    Ok(
        consent_routes_with_clock::<AppState<SimClock>, MemoryConsentStore, SimClock>()
            .merge(middleware_only)
            .with_state(state)
            .layer(middleware::from_fn_with_state(
                auth,
                establish_principal::<TokenIsSubject>,
            )),
    )
}

#[tokio::test(start_paused = true)]
async fn recorded_times_follow_the_services_clock() -> TestResult {
    let store = MemoryConsentStore::default();
    let app = sim_app(
        &store,
        SimClock::starting_at("2031-05-06T07:00:00Z".parse()?),
    )?;
    let grant = decision("granted", "2026-12");
    let hour = std::time::Duration::from_secs(3600);

    let path = "/me/consents/analytics";
    let (status, body) = send(&app, "PUT", path, Some("alice"), None, grant).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["recordedAt"], "2031-05-06T07:00:00Z");
    tokio::time::advance(hour).await;
    send(&app, "GET", "/me/consents", Some("bob"), Some("1"), None).await?;
    tokio::time::advance(hour).await;
    send(&app, "GET", "/ping", Some("carol"), Some("1"), None).await?;

    let recorded: Vec<(String, Timestamp)> = store
        .rows()
        .into_iter()
        .map(|(owner, record)| (owner, record.recorded_at))
        .collect();
    let at = |time: &str| format!("2031-05-06T{time}Z").parse::<Timestamp>();
    assert_eq!(
        recorded,
        [
            ("alice".to_owned(), at("07:00:00")?),
            ("bob".to_owned(), at("08:00:00")?),
            ("bob".to_owned(), at("08:00:00")?),
            ("carol".to_owned(), at("09:00:00")?),
            ("carol".to_owned(), at("09:00:00")?),
        ]
    );
    Ok(())
}

#[test]
fn openapi_documents_the_routes() {
    let document = serde_json::to_value(ConsentOpenApi::openapi()).expect("serializable");
    let paths = &document["paths"];
    assert!(paths["/me/consents"]["get"].is_object());
    assert!(paths["/me/consents/history"]["get"].is_object());
    assert!(paths["/me/consents/{purpose}"]["put"].is_object());
    assert!(document["components"]["schemas"]["ConsentStateDto"].is_object());
}
