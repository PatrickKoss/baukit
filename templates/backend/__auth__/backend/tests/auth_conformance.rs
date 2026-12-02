#[path = "support/erasure.rs"]
mod erasure;
#[path = "support/ports.rs"]
mod ports;

use std::{error::Error, sync::Arc, time::Duration};
use std::{path::PathBuf, process::Command};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    middleware,
    response::Response,
};
use baukit_auth::{AuthState, OidcConfig, OidcVerifier};
use baukit_config::HttpConfig;
use baukit_ratelimit::{InMemoryRateLimitStore, Quota, RateLimitOptions};
use serde_json::Value;
use tower::ServiceExt as _;

use ports::InMemoryPorts;
use ports::test_consent;

use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::finalize_api;
use {{ context.app_crate }}_api::router;
use {{ context.app_crate }}_api::routes;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;

const AUDIENCE: &str = "{{ context.app_name }}-backend";
const WEB_ORIGIN: &str = "https://app.example.com";
const KEYCLOAK_TOOL_TESTS: [&str; 6] = [
    "-m",
    "unittest",
    "scripts/tests/test_erasure_roles.py",
    "scripts/tests/test_keycloak_policy.py",
    "scripts/tests/test_pkce_login.py",
    "scripts/tests/test_reconcile_keycloak.py",
];

#[test]
fn generated_keycloak_tools_pass_their_offline_checks() -> Result<(), Box<dyn Error>> {
    let product_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for arguments in [
        KEYCLOAK_TOOL_TESTS.to_vec(),
        vec![
            "scripts/keycloak_policy.py",
            "--environment-class",
            "development",
        ],
        vec!["scripts/reconcile_keycloak.py", "--check"],
    ] {
        let output = Command::new("python3")
            .args(arguments)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .current_dir(&product_root)
            .output()?;
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn protected_route_conforms_and_maps_subject_to_internal_user() -> Result<(), Box<dyn Error>>
{
    let fixture = erasure::erasure_fixture().await?;
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = OidcVerifier::discover(
        OidcConfig::new(issuer.issuer(), AUDIENCE)?.with_clock_skew(Duration::ZERO),
    )
    .await?;
    let repository = Arc::new(InMemoryItemRepository::new());
    let app = router(
        ApiState::<InMemoryPorts> {
            items: ItemService::new(repository),
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
        },
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;

    baukit_test::check_auth_router_conformance(&app, "/me", &issuer, AUDIENCE).await?;

    assert_item_routes_reject_anonymous_callers(&app).await?;

    let session =
        issuer.issue_session("seeded-test-subject", AUDIENCE, Duration::from_secs(300))?;
    let response = get_me(&app, session.access_token()).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await?)?;
    assert_eq!(body["subject"], "seeded-test-subject");
    assert!(body["id"].as_str().is_some());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/items")
                .header(
                    header::AUTHORIZATION,
                    baukit_test::authorization_header(session.access_token())?,
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"protected"}"#))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(pulled_changes(&app, session.access_token()).await?, 1);
    let second = issuer.issue_session("second-test-subject", AUDIENCE, Duration::from_secs(300))?;
    assert_eq!(pulled_changes(&app, second.access_token()).await?, 0);

    let expired = issuer.mint(
        &issuer
            .claims("seeded-test-subject", AUDIENCE, Duration::from_secs(300))?
            .expires_at(0),
    )?;
    let response = get_me(&app, &expired).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[header::WWW_AUTHENTICATE],
        "Bearer error=\"invalid_token\", error_description=\"expired\""
    );

    assert_refresh_rotation(&app, &issuer, &session).await?;
    Ok(())
}

async fn get_me(app: &Router, token: &str) -> Result<Response, Box<dyn Error>> {
    Ok(app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/me")
                .header(
                    header::AUTHORIZATION,
                    baukit_test::authorization_header(token)?,
                )
                .body(Body::empty())?,
        )
        .await?)
}

/// The number of item changes a full pull returns to the token's principal.
async fn pulled_changes(app: &Router, token: &str) -> Result<usize, Box<dyn Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/sync/items?afterRevision=0")
                .header(
                    header::AUTHORIZATION,
                    baukit_test::authorization_header(token)?,
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await?)?;
    assert_eq!(body.get("more"), Some(&Value::Bool(false)));
    Ok(body
        .get("changes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len))
}

async fn assert_item_routes_reject_anonymous_callers(app: &Router) -> Result<(), Box<dyn Error>> {
    for (method, path) in [
        (Method::GET, "/items"),
        (Method::POST, "/items"),
        (Method::GET, "/sync/items"),
        (Method::GET, "/items/00000000-0000-0000-0000-000000000000"),
        (Method::PUT, "/items/00000000-0000-0000-0000-000000000000"),
        (
            Method::DELETE,
            "/items/00000000-0000-0000-0000-000000000000",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"protected"}"#))?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    Ok(())
}

async fn assert_refresh_rotation(
    app: &Router,
    issuer: &baukit_test::MockOidcServer,
    session: &baukit_test::MockOidcSession,
) -> Result<(), Box<dyn Error>> {
    issuer.set_refresh_delay(Duration::from_millis(20));
    let refreshed = issuer.refresh_session(session.refresh_token()).await?;
    let (concurrent_a, concurrent_b) = tokio::join!(
        issuer.refresh_session(session.refresh_token()),
        issuer.refresh_session(session.refresh_token()),
    );
    concurrent_a?;
    concurrent_b?;
    assert_eq!(issuer.refresh_request_count(), 3);
    let response = get_me(app, refreshed.access_token()).await?;
    assert_eq!(response.status(), StatusCode::OK);

    assert!(issuer.reject_refresh(session.refresh_token()));
    assert!(matches!(
        issuer.refresh_session(session.refresh_token()).await,
        Err(baukit_test::JwtFixtureError::RefreshRejected { ref code })
            if code == "invalid_grant"
    ));
    let revoked =
        issuer.issue_session("revoked-test-subject", AUDIENCE, Duration::from_secs(60))?;
    assert!(issuer.revoke_session(revoked.refresh_token()));
    assert!(matches!(
        issuer.refresh_session(revoked.refresh_token()).await,
        Err(baukit_test::JwtFixtureError::RefreshRejected { ref code })
            if code == "invalid_grant"
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn authentication_runs_before_identity_rate_limiting() -> Result<(), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = OidcVerifier::discover(
        OidcConfig::new(issuer.issuer(), AUDIENCE)?.with_clock_skew(Duration::ZERO),
    )
    .await?;
    let auth = AuthState::new(baukit_auth::ProviderVerifier::from(verifier));
    let app = routes(ApiState::<InMemoryPorts> {
        items: ItemService::new(Arc::new(InMemoryItemRepository::new())),
        users: UserService::new(Arc::new(InMemoryUserRepository::new())),
        auth: auth.clone(),
        erasure: fixture.erasure.clone(),
        consent: test_consent()?,
    });
    let mut options = RateLimitOptions::default();
    options.identity.quota = Quota::new(1, Duration::from_secs(60), 0)?;
    options.ip.enabled = false;
    let app = baukit_ratelimit::layers(app, InMemoryRateLimitStore::default(), options).layer(
        middleware::from_fn_with_state(auth, baukit_auth::establish_principal),
    );
    let config = HttpConfig {
        cors_allowed_origins: vec![WEB_ORIGIN.to_owned()],
        ..HttpConfig::default()
    };
    let app = finalize_api(app, &config, baukit_config::Environment::Local)?;
    let alice = issuer.mint(&issuer.claims("alice", AUDIENCE, Duration::from_secs(60))?)?;
    let bob = issuer.mint(&issuer.claims("bob", AUDIENCE, Duration::from_secs(60))?)?;

    for (token, expected) in [
        (&alice, StatusCode::OK),
        (&alice, StatusCode::TOO_MANY_REQUESTS),
        (&bob, StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/me")
                    .header(header::ORIGIN, WEB_ORIGIN)
                    .header(
                        header::AUTHORIZATION,
                        baukit_test::authorization_header(token)?,
                    )
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), expected);
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            WEB_ORIGIN
        );
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        if expected == StatusCode::TOO_MANY_REQUESTS {
            let exposed = response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS].to_str()?;
            assert!(response.headers().contains_key(header::RETRY_AFTER));
            assert!(exposed.split(',').any(|name| name.trim() == "retry-after"));
        }
    }

    Ok(())
}
