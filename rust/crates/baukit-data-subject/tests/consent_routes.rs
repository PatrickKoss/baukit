//! The consent routes and the Global Privacy Control middleware over an in-memory store.
#[path = "consent/memory.rs"]
mod memory;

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
use baukit_data_subject::consent::{
    ConsentDecision, ConsentOpenApi, ConsentService, ConsentSource, consent_routes,
    record_global_privacy_control,
};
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
struct AppState {
    auth: AuthState<TokenIsSubject>,
    consent: ConsentService<MemoryConsentStore>,
}

impl HasAuthState for AppState {
    type Verifier = TokenIsSubject;

    fn auth_state(&self) -> &AuthState<TokenIsSubject> {
        &self.auth
    }
}

impl FromRef<AppState> for ConsentService<MemoryConsentStore> {
    fn from_ref(state: &AppState) -> Self {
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

#[test]
fn openapi_documents_the_routes() {
    let document = serde_json::to_value(ConsentOpenApi::openapi()).expect("serializable");
    let paths = &document["paths"];
    assert!(paths["/me/consents"]["get"].is_object());
    assert!(paths["/me/consents/history"]["get"].is_object());
    assert!(paths["/me/consents/{purpose}"]["put"].is_object());
    assert!(document["components"]["schemas"]["ConsentStateDto"].is_object());
}
