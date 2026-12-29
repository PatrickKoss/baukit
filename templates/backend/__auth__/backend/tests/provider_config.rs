{% if context.mcp %}use baukit_auth::client_auth::ClientAuth;
use baukit_auth::{IdentityVerifier, access::Caller};
use baukit_config::{BaukitConfig, ConfigLoader, Environment, LiveSecret, Secret};
{% else %}use baukit_auth::{IdentityVerifier, access::Caller};
use baukit_config::{BaukitConfig, ConfigLoader, Environment};
{% endif %}
use std::{error::Error, time::Duration};

use {{ context.app_crate }}_bin::AuthProvider;
use {{ context.app_crate }}_bin::ProductConfig;
use {{ context.app_crate }}_bin::{auth_verifier, identity_deleter};

const STARTUP_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
{% if context.mcp %}use {{ context.app_crate }}_bin::mcp_verifier;
{% endif %}
#[test]
fn every_client_auth_method_is_configurable() -> Result<(), Box<dyn Error>> {
    for (method, credential) in [
        ("none", ""),
        ("client_secret_basic", "client_secret = \"secret\""),
        ("client_secret_post", "client_secret = \"secret\""),
        ("client_assertion_file", "path = \"/run/token\""),
    ] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        let mut settings = String::from("[auth]\nissuer = \"https://id.example\"\n");
        settings.push_str("client_id = \"client_app\"\n");
        for section in ["identity_admin_client_auth", "browser_session.client_auth"] {
            settings.push_str(&format!(
                "[auth.{section}]\nmethod = {method:?}\n{credential}\n"
            ));
        }
        std::fs::write(file.path(), settings)?;
        let auth = ConfigLoader::new("client-auth-test", Environment::Local)?
            .local_file(file.path())
            .without_dotenv()
            .load::<ProductConfig>()?
            .product
            .auth;
        assert_eq!(auth.browser_session.client_auth.method(), method);
        let admin = auth.identity_admin_client_auth.map(|auth| auth.method());
        assert_eq!(admin, Some(method));
    }
    Ok(())
}

#[test]
fn a_refused_identity_admin_url_names_its_setting() -> Result<(), Box<dyn Error>> {
    for provider in ["oidc", "clerk", "workos"] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = {provider:?}\nissuer = \"https://id.example\"\naudience = \"api\"\nclient_id = \"client_app\"\nidentity_admin_base_url = \"http://keycloak:8080\"\nidentity_admin_client_secret = \"admin-secret\"\n"
            ),
        )?;
        let auth = ConfigLoader::new("identity-admin-test", Environment::Local)?
            .local_file(file.path())
            .without_dotenv()
            .load::<ProductConfig>()?
            .product
            .auth;
        let refused = identity_deleter(&auth, Environment::Local)
            .err()
            .ok_or("plain HTTP on a remote host was accepted")?
            .to_string();
        assert!(
            refused.contains("auth.identity_admin_base_url must be an HTTPS URL"),
            "{provider}: {refused}"
        );
        assert!(!refused.contains("admin-secret"), "{refused}");
    }
    Ok(())
}

fn provider_claims(
    server: &baukit_test::MockOidcServer,
    provider: &str,
) -> Result<baukit_test::JwtClaims, Box<dyn Error>> {
    let mut claims = server
        .claims("user_123", "api", Duration::from_secs(300))?
        .claim("azp", "https://app.example")
        .claim("sid", "session_123");
    if provider != "oidc" {
        claims.aud = None;
    }
    Ok(if provider == "clerk" {
        claims
    } else {
        claims.claim("client_id", "client_app")
    })
}

#[tokio::test]
async fn external_issuer_configuration_selects_the_verifier_end_to_end()
-> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    for provider in ["oidc", "clerk", "workos"] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        let jwks = if provider == "oidc" {
            String::new()
        } else {
            format!("jwks_uri = {:?}\n", server.jwks_url())
        };
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = {provider:?}\nissuer = {:?}\naudience = \"api\"\nclient_id = \"client_app\"\nauthorized_parties = [\"https://app.example\"]\n{jwks}",
                server.issuer(),
            ),
        )?;
        let config: BaukitConfig<ProductConfig> =
            ConfigLoader::new("provider-test", Environment::Local)?
                .local_file(file.path())
                .without_dotenv()
                .load()?;
        let verifier = auth_verifier(&config.product.auth, STARTUP_BUDGET).await?;
        let claims = provider_claims(&server, provider)?;
        assert_eq!(
            verifier.verify(&server.mint(&claims)?).await?.subject(),
            "user_123"
        );
        assert!(
            verifier
                .verify(&server.mint(&claims.clone().issuer("https://wrong.example"))?)
                .await
                .is_err()
        );
        assert!(
            verifier
                .verify(&server.mint(&claims.audience("wrong"))?)
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn oidc_authorized_parties_restrict_rest_sessions_only_when_configured()
-> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    for allowed in ["[]", "[\"product-web\", \"product-mobile\"]"] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = \"oidc\"\nissuer = {:?}\naudience = \"api\"\nauthorized_parties = {allowed}\n",
                server.issuer(),
            ),
        )?;
        let loaded: BaukitConfig<ProductConfig> =
            ConfigLoader::new("azp-test", Environment::Local)?
                .local_file(file.path())
                .without_dotenv()
                .load()?;
        let verifier = auth_verifier(&loaded.product.auth, STARTUP_BUDGET).await?;
        for azp in [
            None,
            Some("product-web"),
            Some("product-mobile"),
            Some("foreign-client"),
        ] {
            let mut claims = server.claims("user_123", "api", Duration::from_secs(300))?;
            if let Some(azp) = azp {
                claims = claims.claim("azp", azp);
            }
            assert_eq!(
                verifier.verify(&server.mint(&claims)?).await.is_ok(),
                allowed == "[]" || matches!(azp, Some("product-web" | "product-mobile")),
                "allowlist {allowed}, azp {azp:?}",
            );
        }
    }
    let defaults = {{ context.app_crate }}_bin::AuthConfig {
        provider: AuthProvider::Oidc,
        ..Default::default()
    };
{% if not context.auth_clerk %}    assert!(defaults.authorized_parties.is_empty());
{% else %}    assert!(!defaults.authorized_parties.is_empty());
{% endif %}    Ok(())
}

#[tokio::test]
async fn oidc_sessions_come_from_the_products_own_clients() -> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    let mut config = {{ context.app_crate }}_bin::AuthConfig {
        provider: AuthProvider::Oidc,
        issuer: server.issuer().to_owned(),
        audience: "api".to_owned(),
        first_party_clients: vec!["product-mobile".to_owned()],
        authorized_parties: Vec::new(),
        ..Default::default()
    };
    config.browser_session.enabled = true;
    "product-web".clone_into(&mut config.browser_session.client_id);
    let verifier = auth_verifier(&config, STARTUP_BUDGET).await?;
    for (azp, session) in [
        ("product-mobile", true),
        ("product-web", true),
        ("foreign-client", false),
    ] {
        let claims = server.claims("user_123", "api", Duration::from_secs(300))?;
        let token = server.mint(&claims.claim("azp", azp))?;
        let caller = Caller::from_principal(&verifier.verify(&token).await?);
        assert_eq!(caller.is_session(), session, "azp {azp}");
    }
    Ok(())
}

#[tokio::test]
async fn clerk_accepts_tokens_without_azp_only_when_opted_in() -> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    for allow_missing in [false, true] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = \"clerk\"\nissuer = {:?}\njwks_uri = {:?}\nauthorized_parties = [\"https://app.example\"]\nallow_missing_azp = {allow_missing}\n",
                server.issuer(),
                server.jwks_url(),
            ),
        )?;
        let loaded: BaukitConfig<ProductConfig> =
            ConfigLoader::new("clerk-azp-test", Environment::Local)?
                .local_file(file.path())
                .without_dotenv()
                .load()?;
        let verifier = auth_verifier(&loaded.product.auth, STARTUP_BUDGET).await?;
        let mut claims = server.claims("user_123", "api", Duration::from_secs(300))?;
        claims.aud = None;
        assert_eq!(
            verifier.verify(&server.mint(&claims)?).await.is_ok(),
            allow_missing,
            "missing azp, opt-in {allow_missing}",
        );
        let foreign = claims.clone().claim("azp", "https://foreign.example");
        assert!(verifier.verify(&server.mint(&foreign)?).await.is_err());
        let allowed = claims.claim("azp", "https://app.example");
        assert!(verifier.verify(&server.mint(&allowed)?).await.is_ok());
    }
    let defaults = {{ context.app_crate }}_bin::AuthConfig::default();
    assert!({% if not context.mobile %}!{% endif %}defaults.allow_missing_azp);
    Ok(())
}

{% if context.mcp %}#[tokio::test]
async fn mcp_enforces_provider_token_binding_and_introspection_is_restricted()
-> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    for provider in [
        AuthProvider::Oidc,
        AuthProvider::Clerk,
        AuthProvider::Workos,
    ] {
        let auth = {{ context.app_crate }}_bin::AuthConfig {
            provider,
            ..Default::default()
        };
        let mut config = baukit_mcp::McpConfig {
            enabled: true,
            issuer: "https://public-issuer.example/tenant/".into(),
            jwks_uri: Some(server.jwks_url().into()),
            oauth_client_ids: vec!["client_mcp".into()],
            resource_url: "https://mcp.example/mcp".into(),
            allowed_hosts: vec!["mcp.example".into()],
            ..Default::default()
        };
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        let provider_name = match provider {
            AuthProvider::Oidc => "oidc",
            AuthProvider::Clerk => "clerk",
            AuthProvider::Workos => "workos",
        };
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = {provider_name:?}\nissuer = \"https://rest.example\"\nclient_id = \"client_app\"\n[mcp]\nenabled = true\nissuer = {:?}\njwks_uri = {:?}\noauth_client_ids = [\"client_mcp\"]\nresource_url = {:?}\nallowed_hosts = [\"mcp.example\"]\n",
                config.issuer,
                server.jwks_url(),
                config.resource_url,
            ),
        )?;
        let loaded: BaukitConfig<ProductConfig> =
            ConfigLoader::new("internal-jwks-test", Environment::Local)?
                .local_file(file.path())
                .without_dotenv()
                .load()?;
        assert_eq!(loaded.product.mcp.issuer, config.issuer);
        assert_ne!(server.issuer(), loaded.product.mcp.issuer);
        let verifier =
            mcp_verifier(&loaded.product.auth, &loaded.product.mcp, STARTUP_BUDGET).await?;
        let claims = server
            .claims("user_123", &config.resource_url, Duration::from_secs(300))?
            .issuer(&config.issuer)
            .claim("client_id", "client_mcp");
        assert_eq!(
            verifier.verify(&server.mint(&claims)?).await?.subject(),
            "user_123"
        );
        for invalid in [
            claims.clone().issuer("https://wrong.example"),
            claims.clone().expires_at(0),
        ] {
            assert!(verifier.verify(&server.mint(&invalid)?).await.is_err());
        }
        let invalid_binding = if provider == AuthProvider::Clerk {
            claims.claim("client_id", "another_resource")
        } else {
            claims.audience("rest-api")
        };
        assert!(
            verifier
                .verify(&server.mint(&invalid_binding)?)
                .await
                .is_err()
        );
        config.introspection_client_id = Some("resource".into());
        config.introspection_client_auth = Some(ClientAuth::ClientSecretBasic {
            client_secret: LiveSecret::fixed(Secret::new("secret".into())),
        });
        assert_eq!(
            {{ context.app_crate }}_bin::mcp_policy(&auth, &config).is_ok(),
            provider == AuthProvider::Oidc
        );
    }
    Ok(())
}

#[tokio::test]
async fn clerk_mcp_accepts_dynamically_registered_clients_with_the_required_scopes()
-> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    let auth = {{ context.app_crate }}_bin::AuthConfig {
        provider: AuthProvider::Clerk,
        ..Default::default()
    };
    let config = baukit_mcp::McpConfig {
        enabled: true,
        issuer: "https://clerk.example".into(),
        jwks_uri: Some(server.jwks_url().into()),
        required_scopes: vec!["items:read".into()],
        resource_url: "https://mcp.example/mcp".into(),
        allowed_hosts: vec!["mcp.example".into()],
        ..Default::default()
    };
    let verifier = mcp_verifier(&auth, &config, STARTUP_BUDGET).await?;
    let mut claims = server
        .claims("user_123", &config.resource_url, Duration::from_secs(300))?
        .issuer(&config.issuer)
        .claim("scope", "openid items:read");
    claims.aud = None;
    for client_id in ["client_registered_a", "client_registered_b"] {
        let token = server.mint(&claims.clone().claim("client_id", client_id))?;
        assert_eq!(verifier.verify(&token).await?.subject(), "user_123");
    }
    let claims = claims.claim("client_id", "client_registered_a");
    for invalid in [
        claims.clone().claim("scope", "openid"),
        claims.clone().issuer("https://other.clerk.example"),
        claims.clone().expires_at(0),
    ] {
        assert!(verifier.verify(&server.mint(&invalid)?).await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn clerk_mcp_accepts_exactly_the_listed_clients() -> Result<(), Box<dyn Error>> {
    let server = baukit_test::MockOidcServer::start().await?;
    let auth = {{ context.app_crate }}_bin::AuthConfig {
        provider: AuthProvider::Clerk,
        ..Default::default()
    };
    let mut config = baukit_mcp::McpConfig {
        issuer: "https://clerk.example".into(),
        jwks_uri: Some(server.jwks_url().into()),
        oauth_client_ids: vec!["client_mcp".into(), "client_assistant".into()],
        required_scopes: vec!["items:read".into()],
        ..Default::default()
    };
    let verifier = mcp_verifier(&auth, &config, STARTUP_BUDGET).await?;
    let mut claims = server
        .claims("user_123", "unchecked", Duration::from_secs(300))?
        .issuer(&config.issuer);
    claims.aud = None;
    for client in ["client_mcp", "client_assistant"] {
        let token = server.mint(&claims.clone().claim("client_id", client))?;
        assert_eq!(verifier.verify(&token).await?.client_id(), Some(client));
    }
    let unlisted = claims
        .claim("client_id", "client_registered")
        .claim("scope", "items:read");
    assert!(verifier.verify(&server.mint(&unlisted)?).await.is_err());

    for clients in [vec![""], vec!["client_mcp", " "]] {
        config.oauth_client_ids = clients.into_iter().map(Into::into).collect();
        for jwks_uri in [None, Some(server.jwks_url().into())] {
            config.jwks_uri = jwks_uri;
            assert!(mcp_verifier(&auth, &config, STARTUP_BUDGET).await.is_err());
        }
    }
    Ok(())
}

#[test]
fn startup_rejects_unsupported_introspection_and_unbound_clerk_oauth() -> Result<(), Box<dyn Error>>
{
    for provider in ["oidc", "clerk", "workos"] {
        let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
        std::fs::write(
            file.path(),
            format!(
                "[auth]\nprovider = {provider:?}\nissuer = \"https://identity.example\"\nclient_id = \"client_app\"\n[mcp]\nintrospection_client_id = \"resource\"\nintrospection_client_auth.method = \"client_secret_basic\"\nintrospection_client_auth.client_secret = \"secret\"\n",
            ),
        )?;
        let result = ConfigLoader::new("provider-startup-test", Environment::Local)?
            .local_file(file.path())
            .without_dotenv()
            .load::<ProductConfig>();
        if provider == "oidc" {
            result?;
        } else {
            assert!(
                result
                    .expect_err("managed provider accepted Keycloak introspection")
                    .to_string()
                    .contains("Keycloak introspection")
            );
        }
    }
    let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
    std::fs::write(
        file.path(),
        "[auth]\nprovider = \"clerk\"\nissuer = \"https://identity.example\"\n[mcp]\nenabled = true\nissuer = \"https://identity.example\"\nresource_url = \"https://mcp.example/mcp\"\nallowed_hosts = [\"mcp.example\"]\n",
    )?;
    let error = ConfigLoader::new("provider-startup-test", Environment::Local)?
        .local_file(file.path())
        .without_dotenv()
        .load::<ProductConfig>()
        .expect_err("Clerk MCP started without an OAuth client binding");
    assert!(error.to_string().contains("dedicated OAuth client IDs"));
    std::fs::write(
        file.path(),
        "[auth]\nprovider = \"clerk\"\nissuer = \"https://identity.example\"\n[mcp]\nenabled = true\nissuer = \"https://identity.example\"\nrequired_scopes = [\"items:read\"]\nresource_url = \"https://mcp.example/mcp\"\nallowed_hosts = [\"mcp.example\"]\n",
    )?;
    ConfigLoader::new("provider-startup-test", Environment::Local)?
        .local_file(file.path())
        .without_dotenv()
        .load::<ProductConfig>()?;
    std::fs::write(
        file.path(),
        "[auth]\nprovider = \"clerk\"\nissuer = \"https://identity.example\"\n[mcp]\nenabled = true\nissuer = \"https://identity.example\"\noauth_client_ids = [\"client_mcp\", \"\"]\nrequired_scopes = [\"items:read\"]\nresource_url = \"https://mcp.example/mcp\"\nallowed_hosts = [\"mcp.example\"]\n",
    )?;
    let error = ConfigLoader::new("provider-startup-test", Environment::Local)?
        .local_file(file.path())
        .without_dotenv()
        .load::<ProductConfig>()
        .expect_err("a blank OAuth client ID fell back to the required scopes");
    assert!(error.to_string().contains("oauth_client_ids"), "{error}");
    Ok(())
}

{% endif %}#[tokio::test]
#[ignore = "requires Docker PostgreSQL for product erasure fences"]
async fn configured_provider_authenticates_the_product_route_with_the_same_identity()
-> Result<(), Box<dyn Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use baukit_auth::AuthState;
    use std::sync::Arc;
    use tower::ServiceExt as _;

    use crate::support::{erasure, ports};

    use {{ context.app_crate }}_api::ApiState;
    use {{ context.app_crate }}_api::access::access_table;
    use {{ context.app_crate }}_api::router;
    use {{ context.app_crate }}_bin::InMemoryItemRepository;
    use {{ context.app_crate }}_bin::InMemoryUserRepository;
    use {{ context.app_crate }}_services::UserService;

    let fixture = erasure::erasure_fixture().await?;
    let server = baukit_test::MockOidcServer::start().await?;
    let issuer = "https://external.example/tenant/";
    let users = UserService::new(Arc::new(InMemoryUserRepository::new()));
    let mut user_id = None;
    for provider in ["oidc", "clerk", "workos"] {
        let config = load_auth_config(&format!(
            "[auth]\nprovider = {provider:?}\nissuer = {issuer:?}\naudience = \"api\"\nclient_id = \"client_app\"\nauthorized_parties = [\"https://app.example\"]\nfirst_party_clients = [\"https://app.example\"]\njwks_uri = {:?}\n",
            server.jwks_url(),
        ))?;
        let verifier = auth_verifier(&config.product.auth, STARTUP_BUDGET).await?;
        let app = router(
            ApiState::<ports::InMemoryPorts> {
                items: ports::sim_item_service(Arc::new(InMemoryItemRepository::new())),
                users: users.clone(),
                auth: AuthState::from_shared(verifier),
                erasure: fixture.erasure.clone(),
                consent: ports::test_consent()?,
                credentials: ports::test_credentials()?,
                pending_actions: ports::test_pending_actions()?,
                activity: crate::support::ports::test_activity(),
            },
            access_table()?,
            &baukit_config::HttpConfig::default(),
            baukit_config::Environment::Local,
        )?;
        let claims = provider_claims(&server, provider)?.issuer(issuer);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/me")
                    .header(
                        header::AUTHORIZATION,
                        baukit_test::authorization_header(&server.mint(&claims)?)?,
                    )
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(body["subject"], "user_123");
        let id = body["id"].as_str().ok_or("missing user ID")?.to_owned();
        uuid::Uuid::parse_str(&id)?;
        if let Some(expected) = &user_id {
            assert_eq!(&id, expected);
        } else {
            user_id = Some(id);
        }
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/me")
                    .header(
                        header::AUTHORIZATION,
                        baukit_test::authorization_header(
                            &server.mint(&claims.issuer("https://another.example"))?,
                        )?,
                    )
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

fn load_auth_config(toml: &str) -> Result<BaukitConfig<ProductConfig>, Box<dyn Error>> {
    let file = tempfile::Builder::new().suffix(".toml").tempfile()?;
    std::fs::write(file.path(), toml)?;
    Ok(
        ConfigLoader::new("provider-route-test", Environment::Local)?
            .local_file(file.path())
            .without_dotenv()
            .load()?,
    )
}
