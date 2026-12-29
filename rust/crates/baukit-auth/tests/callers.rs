//! One verified credential of each kind, and the caller that the access rules see.

use std::{error::Error, time::Duration};

use baukit_audit::Via;
use baukit_auth::{
    ApiTokenVerifier, ClerkMcpVerifier, ClerkOAuthVerifier, ClerkVerifier, DynIdentityVerifier,
    IdentityVerifier, NewApiToken, OidcConfig, OidcVerifier, Principal, WorkOsVerifier,
    access::{Caller, Permission},
};
use baukit_test::{InMemoryApiTokenStore, JwtClaims, MockOidcServer};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const LIFETIME: Duration = Duration::from_secs(300);
const NOTES_READ: Permission = Permission::new("notes:read");
const NOTES_WRITE: Permission = Permission::new("notes:write");
const ORIGIN: &str = "https://app.example";

fn assert_session(caller: &Caller) {
    assert!(caller.is_session());
    assert_eq!(caller.via(), Some(Via::Session));
    assert!(caller.may(NOTES_READ) && caller.may(NOTES_WRITE));
}

fn assert_agent_that_reads(caller: &Caller) {
    assert!(!caller.is_session());
    assert!(caller.may(NOTES_READ));
    assert!(!caller.may(NOTES_WRITE));
}

/// Claims that carry one scope, so a missed classification shows as an agent that reads.
fn claims(server: &MockOidcServer) -> Result<JwtClaims, Box<dyn Error>> {
    let mut claims = server
        .claims("user_123", "api", LIFETIME)?
        .claim("scope", "notes:read");
    claims.extra.remove("azp");
    Ok(claims)
}

fn without_audience(mut claims: JwtClaims) -> JwtClaims {
    claims.aud = None;
    claims
}

async fn caller(
    server: &MockOidcServer,
    verifier: &dyn DynIdentityVerifier,
    claims: &JwtClaims,
) -> Result<Caller, Box<dyn Error>> {
    let principal = verifier.verify(&server.mint(claims)?).await?;
    Ok(Caller::from_principal(&principal))
}

#[tokio::test]
async fn a_keycloak_token_of_a_first_party_client_is_a_session() -> TestResult {
    let server = MockOidcServer::start().await?;
    let config = OidcConfig::new(server.issuer(), "api")?.with_allowed_clients([
        "web",
        "mobile",
        "assistant",
    ])?;
    let listed = OidcVerifier::from_jwks_uri(
        config.clone().with_first_party_clients(["web", "mobile"])?,
        server.jwks_url(),
    )?;
    for client in ["web", "mobile"] {
        let claims = claims(&server)?.claim("azp", client);
        assert_session(&caller(&server, &listed, &claims).await?);
    }
    let assistant = claims(&server)?.claim("azp", "assistant");
    assert_agent_that_reads(&caller(&server, &listed, &assistant).await?);

    let unlisted = OidcVerifier::from_jwks_uri(config, server.jwks_url())?;
    let web = claims(&server)?.claim("azp", "web").claim("sid", "s1");
    assert_agent_that_reads(&caller(&server, &unlisted, &web).await?);
    Ok(())
}

#[tokio::test]
async fn a_clerk_web_token_with_a_session_id_is_a_session() -> TestResult {
    let server = MockOidcServer::start().await?;
    let verifier = ClerkVerifier::from_jwks_uri(server.issuer(), [ORIGIN], server.jwks_url())?;
    let web = without_audience(claims(&server)?.claim("azp", ORIGIN));
    let session = web.clone().claim("sid", "sess_1");
    assert_session(&caller(&server, &verifier, &session).await?);

    for no_session in [
        web.clone(),
        web.clone().claim("sid", ""),
        web.claim("sid", json!(["sess_1"])),
        session.claim("act", json!({"sub": "user_support"})),
    ] {
        assert_agent_that_reads(&caller(&server, &verifier, &no_session).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_clerk_native_token_with_a_session_id_is_a_session() -> TestResult {
    let server = MockOidcServer::start().await?;
    let verifier = ClerkVerifier::from_jwks_uri(server.issuer(), [ORIGIN], server.jwks_url())?
        .allow_missing_authorized_party();
    let native = without_audience(claims(&server)?);
    let session = native.clone().claim("sid", "sess_1");
    assert_session(&caller(&server, &verifier, &session).await?);
    assert_agent_that_reads(&caller(&server, &verifier, &native).await?);
    Ok(())
}

#[tokio::test]
async fn a_workos_token_with_a_session_id_is_a_session() -> TestResult {
    let server = MockOidcServer::start().await?;
    let verifier = WorkOsVerifier::from_jwks_uri(server.issuer(), "client_app", server.jwks_url())?;
    let token = without_audience(claims(&server)?.claim("client_id", "client_app"));
    let session = token.clone().claim("sid", "session_1");
    assert_session(&caller(&server, &verifier, &session).await?);
    assert_agent_that_reads(&caller(&server, &verifier, &token).await?);
    Ok(())
}

#[tokio::test]
async fn an_oauth_client_is_an_agent_with_its_scopes() -> TestResult {
    let server = MockOidcServer::start().await?;
    let token = without_audience(
        claims(&server)?
            .claim("client_id", "assistant")
            .claim("sid", "sess_1"),
    );
    let listed =
        ClerkOAuthVerifier::from_jwks_uri(server.issuer(), ["assistant"], server.jwks_url())?;
    let scoped =
        ClerkMcpVerifier::from_jwks_uri(server.issuer(), ["notes:read"], server.jwks_url())?;
    let verifiers: [&dyn DynIdentityVerifier; 2] = [&listed, &scoped];
    for verifier in verifiers {
        let caller = caller(&server, verifier, &token).await?;
        assert_agent_that_reads(&caller);
        assert_eq!(caller.via(), None);
    }
    Ok(())
}

#[tokio::test]
async fn an_api_token_is_an_agent_with_its_permissions() -> TestResult {
    let server = MockOidcServer::start().await?;
    let fallback = OidcVerifier::from_jwks_uri(
        OidcConfig::new(server.issuer(), "api")?.with_first_party_clients(["web"])?,
        server.jwks_url(),
    )?;
    let (_, tokens) = InMemoryApiTokenStore::with_service();
    let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
    let request = NewApiToken::new("CLI", ["notes:read"], expires_at);
    let issued = tokens.issue(Uuid::now_v7(), request).await?;
    let verifier = ApiTokenVerifier::new(tokens, fallback);

    let principal = IdentityVerifier::verify(&verifier, &issued.secret).await?;
    let token = Caller::from_principal(&principal);
    assert_agent_that_reads(&token);
    assert_eq!(token.via(), Some(Via::ApiToken(issued.token.id)));

    let web = claims(&server)?.claim("azp", "web");
    assert_session(&caller(&server, &verifier, &web).await?);
    Ok(())
}

#[test]
fn a_principal_of_an_unknown_adapter_is_an_agent_without_rights() {
    let caller = Caller::from_principal(&Principal::new("alice"));
    assert!(!caller.is_session());
    assert_eq!(caller.via(), None);
    assert!(!caller.may(NOTES_READ));
}

#[tokio::test]
async fn a_principal_with_another_subject_keeps_its_credential() -> TestResult {
    let server = MockOidcServer::start().await?;
    let verifier = OidcVerifier::from_jwks_uri(
        OidcConfig::new(server.issuer(), "api")?
            .with_allowed_clients(["web", "assistant"])?
            .with_first_party_clients(["web"])?,
        server.jwks_url(),
    )?;
    for (client, is_session) in [("web", true), ("assistant", false)] {
        let token = server.mint(&claims(&server)?.claim("azp", client))?;
        let verified = IdentityVerifier::verify(&verifier, &token).await?;
        let renamed = verified.clone().with_subject("account-1");
        assert_eq!(renamed.subject(), "account-1");
        assert_eq!(Caller::from_principal(&renamed).is_session(), is_session);
        assert_eq!(renamed.with_subject(verified.subject()), verified);
    }
    Ok(())
}
