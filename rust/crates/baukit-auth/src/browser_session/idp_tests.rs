use std::time::{Duration, Instant};

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Form, Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use baukit_egress::{AddressPolicy, EgressError};
use baukit_telemetry::testing::TraceCapture;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::client_auth::{ClientAuth, ClientAuthError, OAuthClientError};
use crate::test_discovery::{open_breaker, outage, within_time_limit};
use baukit_config::{LiveSecret, Secret};

use super::{
    BrowserSessionConfig, IdpDiscoveryError,
    idp::{IdentityProvider, IdpError, OidcTokenClient, client_with_own_breaker},
};

type TestError = Box<dyn std::error::Error + Send + Sync>;

const IDP_COMES_UP_AFTER: Duration = Duration::from_secs(3);
const PUBLIC_ISSUER: &str = "http://localhost:18081/realms/test";

fn config(internal_origin: Option<&str>) -> Result<BrowserSessionConfig, TestError> {
    config_for_issuer(PUBLIC_ISSUER, internal_origin)
}

fn config_for_issuer(
    issuer: &str,
    internal_origin: Option<&str>,
) -> Result<BrowserSessionConfig, TestError> {
    let config = BrowserSessionConfig::new(issuer, "web", "acme-session", "http://localhost:8080")?
        .with_insecure_local_cookie(true)
        .with_redirect_uris(["http://localhost:5173/"]);
    match internal_origin {
        Some(origin) => Ok(config.with_internal_issuer(&format!("{origin}/realms/test"))?),
        None => Ok(config),
    }
}

async fn serve_discovery(issuer: Option<&str>) -> Result<String, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let document = json!({
        "issuer": issuer.map_or_else(|| format!("{origin}/realms/test"), str::to_owned),
        "jwks_uri": format!("{origin}/realms/test/protocol/openid-connect/certs"),
        "token_endpoint": format!("{origin}/realms/test/protocol/openid-connect/token"),
    });
    let router = Router::new()
        .route(
            "/realms/test/.well-known/openid-configuration",
            get(|State(document): State<Value>| async move { Json(document) }),
        )
        .with_state(document);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(origin)
}

#[tokio::test]
async fn discovery_uses_the_internal_issuer_and_checks_the_public_name() -> Result<(), TestError> {
    let origin = serve_discovery(Some(PUBLIC_ISSUER)).await?;
    let client = OidcTokenClient::discover(&config(Some(&origin))?).await;
    assert!(client.is_ok());
    Ok(())
}

#[tokio::test]
async fn discovery_rejects_a_document_that_names_the_internal_issuer() -> Result<(), TestError> {
    let origin = serve_discovery(None).await?;
    let outcome = OidcTokenClient::discover(&config(Some(&origin))?).await;
    assert!(matches!(outcome, Err(IdpDiscoveryError::IssuerMismatch)));
    Ok(())
}

#[tokio::test]
async fn public_issuer_that_is_unreachable_fails_without_an_internal_issuer()
-> Result<(), TestError> {
    let budget = Duration::from_secs(1);
    let started = Instant::now();
    let outcome = OidcTokenClient::discover(&config(None)?.with_startup_budget(budget)?).await;
    assert!(started.elapsed() >= budget);
    assert!(matches!(
        outcome,
        Err(IdpDiscoveryError::BudgetExhausted { last, .. }) if matches!(*last, IdpDiscoveryError::Request(_))
    ));
    Ok(())
}

#[tokio::test]
async fn discovery_waits_for_an_idp_that_comes_up_late() -> Result<(), TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let document = json!({
        "issuer": format!("{origin}/realms/test"),
        "jwks_uri": format!("{origin}/realms/test/protocol/openid-connect/certs"),
        "token_endpoint": format!("{origin}/realms/test/protocol/openid-connect/token"),
    });
    let started = Instant::now();
    let router = Router::new()
        .route(
            "/realms/test/.well-known/openid-configuration",
            get(move |State(document): State<Value>| async move {
                if started.elapsed() < IDP_COMES_UP_AFTER {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                Json(document).into_response()
            }),
        )
        .with_state(document);
    tokio::spawn(async move { axum::serve(listener, router).await });
    let issuer = format!("{origin}/realms/test");
    let client = OidcTokenClient::discover(&config_for_issuer(&issuer, None)?).await;
    assert!(client.is_ok());
    assert!(started.elapsed() >= IDP_COMES_UP_AFTER);
    Ok(())
}

#[tokio::test]
async fn an_open_discovery_breaker_does_not_block_the_token_exchange() -> Result<(), TestError> {
    within_time_limit(async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let issuer = format!("{origin}/realms/test");
        let document = json!({
            "issuer": issuer,
            "jwks_uri": format!("{issuer}/protocol/openid-connect/certs"),
            "token_endpoint": format!("{issuer}/protocol/openid-connect/token"),
        });
        let router = outage()
            .route(
                "/realms/test/.well-known/openid-configuration",
                get(|| async { Json(document) }),
            )
            .route(
                "/realms/test/protocol/openid-connect/token",
                post(|| async { Json(json!({"access_token": "issued", "expires_in": 300})) }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await });
        let config = config_for_issuer(&issuer, None)?;
        let discovery = client_with_own_breaker(&config)?;
        let client = OidcTokenClient::discover_through(&discovery, &config).await?;
        open_breaker(&discovery, &origin).await;

        let tokens = client
            .exchange("code", "verifier", "http://localhost:5173/")
            .await?;

        assert_eq!(tokens.access_token.as_str(), "issued");
        Ok(())
    })
    .await
}

async fn serve_root_discovery(issuer: &str) -> Result<String, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let document = json!({
        "issuer": issuer.replace("{origin}", &origin),
        "jwks_uri": format!("{origin}/jwks"),
        "token_endpoint": format!("{origin}/token"),
    });
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|State(document): State<Value>| async move { Json(document) }),
        )
        .with_state(document);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(origin)
}

async fn discover_root_issuer(
    configured_slash: &str,
    document_issuer: &str,
) -> Result<Result<(), IdpDiscoveryError>, TestError> {
    let origin = serve_root_discovery(document_issuer).await?;
    let issuer = format!("{origin}{configured_slash}");
    let outcome = OidcTokenClient::discover(&config_for_issuer(&issuer, None)?).await;
    Ok(outcome.map(|_| ()))
}

#[tokio::test]
async fn pathless_issuer_without_trailing_slash_matches_as_configured() -> Result<(), TestError> {
    assert!(discover_root_issuer("", "{origin}").await?.is_ok());
    Ok(())
}

#[tokio::test]
async fn pathless_issuer_with_trailing_slash_matches_as_configured() -> Result<(), TestError> {
    assert!(discover_root_issuer("/", "{origin}/").await?.is_ok());
    Ok(())
}

#[tokio::test]
async fn pathless_issuer_rejects_a_document_that_differs_by_the_trailing_slash()
-> Result<(), TestError> {
    let without = discover_root_issuer("", "{origin}/").await?;
    assert!(matches!(without, Err(IdpDiscoveryError::IssuerMismatch)));
    let with = discover_root_issuer("/", "{origin}").await?;
    assert!(matches!(with, Err(IdpDiscoveryError::IssuerMismatch)));
    Ok(())
}

async fn serve_unavailable_token_endpoint(calls: Arc<AtomicUsize>) -> Result<String, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let document = json!({
        "issuer": format!("{origin}/realms/test"),
        "jwks_uri": format!("{origin}/realms/test/protocol/openid-connect/certs"),
        "token_endpoint": format!("{origin}/realms/test/protocol/openid-connect/token"),
    });
    let router = Router::new()
        .route(
            "/realms/test/.well-known/openid-configuration",
            get(|State(document): State<Value>| async move { Json(document) }),
        )
        .route(
            "/realms/test/protocol/openid-connect/token",
            post(move || async move {
                calls.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::RETRY_AFTER, "60")],
                )
            }),
        )
        .with_state(document);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(origin)
}

#[tokio::test]
async fn an_open_idp_circuit_fails_fast_as_unavailable_not_as_a_rejected_grant()
-> Result<(), TestError> {
    let calls = Arc::new(AtomicUsize::new(0));
    let origin = serve_unavailable_token_endpoint(Arc::clone(&calls)).await?;
    let issuer = format!("{origin}/realms/test");
    let client = OidcTokenClient::discover(&config_for_issuer(&issuer, None)?).await?;
    assert!(matches!(
        client.refresh("refresh-token").await,
        Err(IdpError::Unavailable(EgressError::Status { .. }))
    ));
    let started = Instant::now();
    let outcome = client.refresh("refresh-token").await.map(|_| ());
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(
        matches!(
            outcome,
            Err(IdpError::Unavailable(EgressError::CircuitOpen { .. }))
        ),
        "an open circuit maps to idp_unavailable (503) and keeps the session: {outcome:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    Ok(())
}

/// An IdP that lists `methods` and answers each token request with `status` and an OAuth error.
async fn serve_refusing_idp(
    methods: Option<&[&str]>,
    status: StatusCode,
    error: &'static str,
) -> Result<String, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let mut document = json!({
        "issuer": origin,
        "jwks_uri": format!("{origin}/jwks"),
        "token_endpoint": format!("{origin}/token"),
    });
    if let Some(methods) = methods {
        document["token_endpoint_auth_methods_supported"] = json!(methods);
    }
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|State(document): State<Value>| async move { Json(document) }),
        )
        .route(
            "/token",
            post(move || async move { (status, Json(json!({"error": error}))) }),
        )
        .with_state(document);
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(origin)
}

fn secret_post() -> ClientAuth {
    ClientAuth::ClientSecretPost {
        client_secret: LiveSecret::fixed(Secret::new("secret".to_owned())),
    }
}

#[tokio::test]
async fn startup_fails_when_the_idp_does_not_list_the_client_auth_method() -> Result<(), TestError>
{
    for (methods, auth, supported) in [
        (
            Some(["client_secret_basic"].as_slice()),
            secret_post(),
            false,
        ),
        (None, secret_post(), false),
        (Some(["client_secret_post"].as_slice()), secret_post(), true),
        (
            Some(["client_secret_basic"].as_slice()),
            ClientAuth::None,
            true,
        ),
    ] {
        let origin = serve_refusing_idp(methods, StatusCode::OK, "").await?;
        let config = config_for_issuer(&origin, None)?.with_client_auth(auth);
        let outcome = OidcTokenClient::discover(&config).await;
        match outcome {
            Ok(_) => assert!(supported, "{methods:?}"),
            Err(IdpDiscoveryError::ClientAuth(ClientAuthError::UnsupportedMethod { .. })) => {
                assert!(!supported, "{methods:?}");
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[tokio::test]
async fn only_a_refused_grant_is_an_invalid_grant() -> Result<(), TestError> {
    for (status, code, invalid_grant) in [
        (StatusCode::BAD_REQUEST, "invalid_grant", true),
        (StatusCode::BAD_REQUEST, "invalid_request", true),
        (StatusCode::BAD_REQUEST, "invalid_client", false),
        (StatusCode::UNAUTHORIZED, "invalid_client", false),
        (StatusCode::BAD_REQUEST, "unauthorized_client", false),
        (StatusCode::UNAUTHORIZED, "unauthorized_client", false),
        (StatusCode::BAD_REQUEST, "unsupported_grant_type", false),
        (StatusCode::UNAUTHORIZED, "other", false),
    ] {
        let origin = serve_refusing_idp(Some(&["client_secret_post"]), status, code).await?;
        let config = config_for_issuer(&origin, None)?.with_client_auth(secret_post());
        let client = OidcTokenClient::discover(&config).await?;
        let Err(error) = client.refresh("refresh-token").await else {
            return Err("the IdP refused the refresh".into());
        };
        assert_eq!(
            matches!(error, IdpError::InvalidGrant),
            invalid_grant,
            "{status} {code}"
        );
        if code == "invalid_client"
            || (status, code) == (StatusCode::UNAUTHORIZED, "unauthorized_client")
        {
            assert!(matches!(
                error,
                IdpError::ClientRefused(OAuthClientError::ClientRefused { .. })
            ));
        }
    }
    Ok(())
}

struct RevokingIdp {
    origin: String,
    revoked: Arc<Mutex<Vec<String>>>,
}

impl RevokingIdp {
    fn revoked(&self) -> Vec<String> {
        self.revoked.lock().expect("revoked tokens").clone()
    }
}

/// An IdP that puts `revocation_endpoint` in its document and takes revocations at its own
/// `/realms/test/protocol/openid-connect/revoke`.
async fn serve_revoking_idp(revocation_endpoint: &str) -> Result<RevokingIdp, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let revoked = Arc::<Mutex<Vec<String>>>::default();
    let document = json!({
        "issuer": PUBLIC_ISSUER,
        "jwks_uri": format!("{origin}/realms/test/protocol/openid-connect/certs"),
        "token_endpoint": format!("{origin}/realms/test/protocol/openid-connect/token"),
        "revocation_endpoint": revocation_endpoint,
        "end_session_endpoint": format!("{PUBLIC_ISSUER}/protocol/openid-connect/logout"),
    });
    let received = Arc::clone(&revoked);
    let router = Router::new()
        .route(
            "/realms/test/.well-known/openid-configuration",
            get(|| async { Json(document) }),
        )
        .route(
            "/realms/test/protocol/openid-connect/revoke",
            post(
                move |Form(form): Form<HashMap<String, String>>| async move {
                    let token = form.get("token").cloned().unwrap_or_default();
                    received.lock().expect("revoked tokens").push(token);
                },
            ),
        );
    tokio::spawn(async move { axum::serve(listener, router).await });
    Ok(RevokingIdp { origin, revoked })
}

#[tokio::test]
async fn revocation_uses_the_internal_address_and_logout_the_public_one() -> Result<(), TestError> {
    let idp =
        serve_revoking_idp(&format!("{PUBLIC_ISSUER}/protocol/openid-connect/revoke")).await?;
    let client = OidcTokenClient::discover(&config(Some(&idp.origin))?).await?;

    client.revoke("refresh-token").await?;

    assert_eq!(idp.revoked(), ["refresh-token"]);
    let logout = client.end_session_url(None).ok_or("no end session URL")?;
    assert!(logout.starts_with(PUBLIC_ISSUER), "{logout}");
    Ok(())
}

#[tokio::test]
async fn revocation_outside_the_issuer_keeps_its_own_address() -> Result<(), TestError> {
    let elsewhere = serve_revoking_idp("http://localhost:1/unused").await?;
    let other_host = format!(
        "{}/realms/test/protocol/openid-connect/revoke",
        elsewhere.origin
    );
    let idp = serve_revoking_idp(&other_host).await?;
    let config = config(Some(&idp.origin))?.with_egress_policy(AddressPolicy::AllowLoopback);
    let capture = TraceCapture::install();
    let client = OidcTokenClient::discover(&config).await?;

    client.revoke("refresh-token").await?;

    assert_eq!(elsewhere.revoked(), ["refresh-token"]);
    assert!(idp.revoked().is_empty());
    let addresses: Vec<String> = capture
        .finished_spans()
        .iter()
        .filter(|span| span.name == "egress.request")
        .flat_map(|span| &span.attributes)
        .filter(|attribute| attribute.key.as_str() == "server.address")
        .map(|attribute| attribute.value.to_string())
        .collect();
    assert!(
        addresses.iter().all(|address| address == "127.0.0.1"),
        "{addresses:?}"
    );
    assert_eq!(addresses.len(), 2);
    Ok(())
}

#[tokio::test]
async fn revocation_in_a_realm_that_only_shares_a_prefix_is_not_redirected() -> Result<(), TestError>
{
    let idp =
        serve_revoking_idp(&format!("{PUBLIC_ISSUER}-2/protocol/openid-connect/revoke")).await?;
    let client = OidcTokenClient::discover(&config(Some(&idp.origin))?).await?;

    assert!(matches!(
        client.revoke("refresh-token").await,
        Err(IdpError::Unavailable(EgressError::Destination(_)))
    ));
    assert!(idp.revoked().is_empty());
    Ok(())
}
