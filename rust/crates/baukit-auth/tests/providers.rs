#![cfg(test)]
use baukit_auth::{
    CLERK_SIGN_IN_TIME_CLAIM, ClerkOAuthVerifier, ClerkVerifier, DynIdentityVerifier,
    IdentityVerifier, OidcConfigError, ProviderVerifierError, VerificationError, WorkOsVerifier,
};
use baukit_test::{JwtClaims, MockOidcServer};
use serde_json::json;
use std::{error::Error, time::Duration};

#[tokio::test]
async fn provider_sessions_map_issuer_and_organization() -> Result<(), Box<dyn Error>> {
    let server = MockOidcServer::start().await?;
    let clerk =
        ClerkVerifier::from_jwks_uri(server.issuer(), ["https://app.example"], server.jwks_url())?
            .with_audiences(["api"])?;
    let workos = WorkOsVerifier::from_jwks_uri(server.issuer(), "client_app", server.jwks_url())?
        .with_audiences(["api"])?;
    let base = server.claims("user_123", "api", Duration::from_secs(300))?;
    for (verifier, claims) in [
        (
            &clerk as &dyn DynIdentityVerifier,
            base.clone()
                .claim("azp", "https://app.example")
                .claim("o", serde_json::json!({"id":"org_123"})),
        ),
        (
            &workos as &dyn DynIdentityVerifier,
            base.clone()
                .claim("client_id", "client_app")
                .claim("org_id", "org_123"),
        ),
    ] {
        let identity = verifier.verify(&server.mint(&claims)?).await?;
        assert_eq!(identity.subject(), "user_123");
        assert_eq!(identity.organization(), Some("org_123"));
        assert_eq!(identity.issuer(), Some(server.issuer()));
    }
    Ok(())
}

#[tokio::test]
async fn clerk_oauth_requires_a_listed_client_and_rejects_session_tokens()
-> Result<(), Box<dyn Error>> {
    let server = MockOidcServer::start().await?;
    let verifier = ClerkOAuthVerifier::from_jwks_uri(
        server.issuer(),
        ["client_mcp", "client_assistant"],
        server.jwks_url(),
    )?;
    let claims = server
        .claims("user_123", "client_mcp", Duration::from_secs(300))?
        .claim("scope", "items:read");
    for client in ["client_mcp", "client_assistant"] {
        let token = server.mint(&claims.clone().claim("client_id", client))?;
        let principal = verifier.verify(&token).await?;
        assert_eq!(principal.client_id(), Some(client));
        assert!(principal.scopes().contains("items:read"));
    }
    for refused in [json!("client_another"), json!(""), json!(null)] {
        let token = server.mint(&claims.clone().claim("client_id", refused))?;
        assert!(matches!(
            verifier.verify(&token).await,
            Err(VerificationError::WrongClientId)
        ));
    }
    for malformed in [json!(7), json!(["client_mcp"])] {
        let token = server.mint(&claims.clone().claim("client_id", malformed))?;
        assert!(matches!(
            verifier.verify(&token).await,
            Err(VerificationError::InvalidPrincipalContext)
        ));
    }
    assert!(matches!(
        verifier
            .verify(
                &server.mint(
                    &server
                        .claims("user_123", "client_mcp", Duration::from_secs(300))?
                        .claim("azp", "https://app.example")
                )?
            )
            .await,
        Err(VerificationError::WrongClientId)
    ));
    let claims = claims.claim("client_id", "client_mcp");
    for invalid in [
        claims.clone().issuer("https://another.example"),
        claims.expires_at(0),
    ] {
        assert!(verifier.verify(&server.mint(&invalid)?).await.is_err());
    }
    Ok(())
}

#[test]
fn clerk_oauth_refuses_an_empty_client_list_and_a_blank_entry() {
    let issuer = "https://clerk.example";
    for clients in [vec![], vec![""], vec!["client_mcp", " "]] {
        for result in [
            ClerkOAuthVerifier::new(issuer, clients.clone()),
            ClerkOAuthVerifier::from_jwks_uri(issuer, clients.clone(), "https://keys.example/jwks"),
        ] {
            assert!(
                matches!(
                    result,
                    Err(ProviderVerifierError::Configuration(
                        OidcConfigError::EmptyValue("client ID")
                    ))
                ),
                "{clients:?}"
            );
        }
    }
}

#[tokio::test]
async fn provider_verifiers_preserve_the_exact_issuer_text() -> Result<(), Box<dyn Error>> {
    let server = MockOidcServer::start().await?;
    for issuer in [
        "https://identity.example",
        "https://identity.example/",
        "https://identity.example/tenant/",
    ] {
        let verifiers: [Box<dyn DynIdentityVerifier>; 4] = [
            Box::new(baukit_auth::OidcVerifier::from_jwks_uri(
                baukit_auth::OidcConfig::new(issuer, "api")?,
                server.jwks_url(),
            )?),
            Box::new(ClerkVerifier::from_jwks_uri(
                issuer,
                ["https://app.example"],
                server.jwks_url(),
            )?),
            Box::new(WorkOsVerifier::from_jwks_uri(
                issuer,
                "client_app",
                server.jwks_url(),
            )?),
            Box::new(ClerkOAuthVerifier::from_jwks_uri(
                issuer,
                ["client_app"],
                server.jwks_url(),
            )?),
        ];
        let session = JwtClaims {
            aud: None,
            ..server.claims("user_123", "api", Duration::from_secs(300))?
        }
        .issuer(issuer)
        .claim("azp", "https://app.example");
        let api = session.clone().audience("api");
        let access = session.clone().claim("client_id", "client_app");
        let alternate = if issuer.ends_with('/') {
            issuer.trim_end_matches('/').to_owned()
        } else {
            format!("{issuer}/")
        };
        for (verifier, claims) in verifiers.iter().zip([&api, &session, &access, &access]) {
            let principal = verifier.verify(&server.mint(claims)?).await?;
            assert_eq!(principal.issuer(), Some(issuer));
            assert!(matches!(
                verifier
                    .verify(&server.mint(&claims.clone().issuer(&alternate))?)
                    .await,
                Err(VerificationError::WrongIssuer)
            ));
        }
    }
    Ok(())
}

struct DiscoveryServer {
    issuer: String,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl DiscoveryServer {
    async fn start(suffix: &str, jwks_uri: &str) -> Result<Self, Box<dyn Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let issuer = format!("http://{}{suffix}", listener.local_addr()?);
        let metadata = serde_json::json!({"issuer": issuer, "jwks_uri": jwks_uri});
        let router = axum::Router::new().route(
            &format!(
                "{}/.well-known/openid-configuration",
                suffix.trim_end_matches('/')
            ),
            axum::routing::get(move || {
                let metadata = metadata.clone();
                async move { axum::Json(metadata) }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self { issuer, task })
    }
}

impl Drop for DiscoveryServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test]
async fn discovery_requires_exact_issuer_text_including_trailing_slashes()
-> Result<(), Box<dyn Error>> {
    let keys = MockOidcServer::start().await?;
    for suffix in ["", "/", "/tenant/"] {
        let server = DiscoveryServer::start(suffix, keys.jwks_url()).await?;
        let config = baukit_auth::OidcConfig::new(&server.issuer, "api")?;
        let verifier = baukit_auth::OidcVerifier::discover(config).await?;
        let claims = keys
            .claims("user_123", "api", Duration::from_secs(300))?
            .issuer(&server.issuer);
        assert_eq!(
            verifier.verify(&keys.mint(&claims)?).await?.issuer(),
            Some(server.issuer.as_str())
        );
        let alternate = if suffix.ends_with('/') {
            server.issuer.trim_end_matches('/').to_owned()
        } else {
            format!("{}/", server.issuer)
        };
        assert!(matches!(
            baukit_auth::OidcVerifier::discover(baukit_auth::OidcConfig::new(alternate, "api")?)
                .await,
            Err(VerificationError::DiscoveryIssuerMismatch)
        ));
    }
    Ok(())
}

#[tokio::test]
async fn clerk_mcp_accepts_any_registered_client_with_the_product_scopes()
-> Result<(), Box<dyn Error>> {
    let server = MockOidcServer::start().await?;
    let verifier = baukit_auth::ClerkMcpVerifier::from_jwks_uri(
        server.issuer(),
        ["product:mcp"],
        server.jwks_url(),
    )?;
    let unscoped = || -> Result<baukit_test::JwtClaims, Box<dyn Error>> {
        let mut claims = server.claims("user_123", "unused", Duration::from_secs(300))?;
        claims.aud = None;
        Ok(claims)
    };
    let claims = |client: &str| -> Result<baukit_test::JwtClaims, Box<dyn Error>> {
        Ok(unscoped()?
            .claim("client_id", client)
            .claim("scope", "openid product:mcp product:items:read")
            .claim("jti", "oat_test"))
    };
    for client in ["client_dcr_one", "client_dcr_two"] {
        let principal = verifier.verify(&server.mint(&claims(client)?)?).await?;
        assert_eq!(principal.subject(), "user_123");
        assert_eq!(principal.client_id(), Some(client));
        assert!(principal.scopes().contains("product:items:read"));
    }
    let base = claims("client_dcr_one")?;
    for (invalid, expected) in [
        (
            base.clone().claim("scope", "openid other:mcp"),
            VerificationError::MissingScope,
        ),
        (
            base.clone().claim("scope", serde_json::Value::Null),
            VerificationError::MissingScope,
        ),
        (
            base.clone().issuer("https://another.example"),
            VerificationError::WrongIssuer,
        ),
        (base.clone().expires_at(0), VerificationError::Expired),
        (
            base.clone().claim("client_id", serde_json::Value::Null),
            VerificationError::WrongClientId,
        ),
        (
            unscoped()?
                .claim("azp", "https://app.example")
                .claim("sid", "sess_123")
                .claim("scope", "product:mcp"),
            VerificationError::WrongClientId,
        ),
    ] {
        let error = verifier
            .verify(&server.mint(&invalid)?)
            .await
            .expect_err("invalid Clerk MCP token accepted");
        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&expected)
        );
    }
    let token = server.mint(&base)?;
    let (signed, signature) = token.rsplit_once('.').ok_or("token has no signature")?;
    let forged = format!("{signed}.{}", signature.chars().rev().collect::<String>());
    assert!(verifier.verify(&forged).await.is_err());
    assert!(matches!(
        baukit_auth::ClerkMcpVerifier::new(server.issuer(), Vec::<String>::new()),
        Err(baukit_auth::ProviderVerifierError::Configuration(
            baukit_auth::OidcConfigError::EmptyValue("required scope")
        ))
    ));
    Ok(())
}

#[tokio::test]
async fn clerk_sessions_take_authenticated_at_from_the_sign_in_time_claim()
-> Result<(), Box<dyn Error>> {
    let server = MockOidcServer::start().await?;
    let clerk =
        ClerkVerifier::from_jwks_uri(server.issuer(), ["https://app.example"], server.jwks_url())?;
    let base = JwtClaims {
        aud: None,
        ..server.claims("user_123", "api", Duration::from_secs(300))?
    }
    .claim("azp", "https://app.example");
    let signed_in = 1_700_000_000_i64;

    let present = clerk
        .verify(&server.mint(&base.clone().claim(CLERK_SIGN_IN_TIME_CLAIM, signed_in))?)
        .await?;
    assert_eq!(
        present.authenticated_at(),
        jiff::Timestamp::from_second(signed_in).ok()
    );

    let missing = clerk.verify(&server.mint(&base.clone())?).await?;
    assert_eq!(missing.authenticated_at(), None);

    let auth_time_only = clerk
        .verify(&server.mint(&base.clone().claim("auth_time", signed_in))?)
        .await?;
    assert_eq!(
        auth_time_only.authenticated_at(),
        jiff::Timestamp::from_second(signed_in).ok()
    );

    for malformed in [
        serde_json::json!("1700000000"),
        serde_json::json!(-1),
        serde_json::json!(1.5),
    ] {
        assert!(matches!(
            clerk
                .verify(&server.mint(&base.clone().claim(CLERK_SIGN_IN_TIME_CLAIM, malformed))?)
                .await,
            Err(VerificationError::MalformedToken)
        ));
    }
    Ok(())
}
