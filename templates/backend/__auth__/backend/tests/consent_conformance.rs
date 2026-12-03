#[path = "support/erasure.rs"]
mod erasure;
#[path = "support/ports.rs"]
mod ports;

use std::{error::Error, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use baukit_auth::{AuthState, OidcConfig, OidcVerifier};
use baukit_config::HttpConfig;
use baukit_test::MockOidcServer;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use ports::InMemoryPorts;
use ports::test_consent;

use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::router;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;

const AUDIENCE: &str = "{{ context.app_name }}-backend";
const BODY_LIMIT: usize = 1024 * 1024;
const TOKEN_LIFETIME: Duration = Duration::from_secs(300);

struct Reply {
    status: StatusCode,
    body: Value,
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    gpc: bool,
    body: Option<Value>,
) -> Result<Reply, Box<dyn Error>> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(token)?,
        );
    }
    if gpc {
        request = request.header("sec-gpc", "1");
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?,
        None => request.body(Body::empty())?,
    };
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), BODY_LIMIT).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Reply { status, body })
}

/// The router and the erasure fixture that owns its PostgreSQL container; drop both together.
type App = (Router, erasure::ErasureFixture);

async fn app(issuer: &MockOidcServer) -> Result<App, Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let verifier = OidcVerifier::discover(
        OidcConfig::new(issuer.issuer(), AUDIENCE)?.with_clock_skew(Duration::ZERO),
    )
    .await?;
    let app = router(
        ApiState::<InMemoryPorts> {
            items: ItemService::new(Arc::new(InMemoryItemRepository::new())),
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
        },
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    Ok((app, fixture))
}

fn decision(value: &str) -> Value {
    json!({ "decision": value, "policyVersion": "1" })
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn consent_routes_are_scoped_to_the_caller() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture) = app(&issuer).await?;
    let alice = issuer.issue_session("consent-alice", AUDIENCE, TOKEN_LIFETIME)?;
    let bob = issuer.issue_session("consent-bob", AUDIENCE, TOKEN_LIFETIME)?;

    let granted = send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        Some(alice.access_token()),
        false,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);

    for path in ["/me/consents", "/me/consents/history"] {
        let reply = send(
            &app,
            Method::GET,
            path,
            Some(bob.access_token()),
            false,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        let rows = reply
            .body
            .get("consents")
            .or_else(|| reply.body.get("records"));
        assert_eq!(rows, Some(&json!([])), "{path} leaked another account");
    }

    let own = send(
        &app,
        Method::GET,
        "/me/consents",
        Some(alice.access_token()),
        false,
        None,
    )
    .await?;
    assert_eq!(own.body["policyVersion"], "1");
    assert_eq!(own.body["exempt"], json!(["necessary"]));
    assert_eq!(own.body["consents"][0]["purpose"], "analytics");
    assert_eq!(own.body["consents"][0]["decision"], "granted");

    for path in ["/me/consents", "/me/consents/history"] {
        let reply = send(&app, Method::GET, path, None, false, None).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let anonymous = send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        None,
        false,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn sec_gpc_withdraws_sale_share_and_analytics() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture) = app(&issuer).await?;
    let alice = issuer.issue_session("consent-gpc", AUDIENCE, TOKEN_LIFETIME)?;
    let token = Some(alice.access_token());

    send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        token,
        false,
        Some(decision("granted")),
    )
    .await?;
    let items = send(&app, Method::GET, "/items", token, true, None).await?;
    assert_eq!(items.status, StatusCode::OK);

    let state = send(&app, Method::GET, "/me/consents", token, false, None).await?;
    let consents = state.body["consents"].as_array().ok_or("no consents")?;
    let mut withdrawn: Vec<&str> = consents
        .iter()
        .filter(|record| {
            record["decision"] == "withdrawn" && record["source"] == "global_privacy_control"
        })
        .filter_map(|record| record["purpose"].as_str())
        .collect();
    withdrawn.sort_unstable();
    assert_eq!(withdrawn, ["analytics", "sale", "share"]);

    let conflict = send(
        &app,
        Method::PUT,
        "/me/consents/sale",
        token,
        true,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(
        conflict.body["error"]["code"],
        "consent_global_privacy_control_conflict"
    );

    let exempt = send(
        &app,
        Method::PUT,
        "/me/consents/necessary",
        token,
        false,
        Some(decision("withdrawn")),
    )
    .await?;
    assert_eq!(exempt.status, StatusCode::CONFLICT);
    assert_eq!(exempt.body["error"]["code"], "consent_purpose_exempt");
    Ok(())
}
