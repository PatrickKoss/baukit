use std::{error::Error, path::PathBuf};

{% if not context.auth_oidc %}use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
{% endif %}{% if not context.auth_oidc %}use baukit_auth::{IdentityVerifier, VerificationError};
{% elif context.web or context.mobile %}use baukit_auth::IdentityVerifier;
{% endif %}use baukit_config::{BaukitConfig, ConfigLoader, Environment};
{% if context.auth_oidc %}use baukit_erasure::IdentityAccountDeleter;
{% endif %}use baukit_test::{% if not context.auth_oidc or context.web or context.mobile %}{KeycloakLogin, KeycloakTestContainer}{% else %}KeycloakTestContainer{% endif %};
use serde_json::Value;

use {{ context.app_crate }}_bin::AuthConfig;
use {{ context.app_crate }}_bin::AuthProvider;
use {{ context.app_crate }}_bin::ProductConfig;
{% if not context.auth_oidc or context.web or context.mobile %}use {{ context.app_crate }}_bin::auth_verifier;
{% endif %}{% if context.auth_oidc %}use {{ context.app_crate }}_bin::identity_deleter;
{% endif %}
{% if not context.auth_oidc or context.web or context.mobile %}const STARTUP_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

{% endif %}const PRODUCT: &str = "{{ context.app_name }}";

fn product_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn realm_export() -> Result<Value, Box<dyn Error>> {
    let export = std::fs::read(product_root().join("keycloak/realm.json"))?;
    Ok(serde_json::from_slice(&export)?)
}

{% if context.auth_oidc and (context.web or context.mobile) %}fn registered_redirect(client_id: &str) -> Result<String, Box<dyn Error>> {
    let realm = realm_export()?;
    let redirect = realm
        .get("clients")
        .and_then(Value::as_array)
        .ok_or("realm has no clients")?
        .iter()
        .find(|client| client.get("clientId").is_some_and(|id| id == client_id))
        .and_then(|client| client.pointer("/redirectUris/0"))
        .and_then(Value::as_str)
        .ok_or("the sign-in client has no redirect")?;
    Ok(redirect.trim_end_matches('*').to_owned())
}

{% endif %}async fn start_product_realm() -> Result<(KeycloakTestContainer, AuthConfig), Box<dyn Error>> {
    let mut realm = realm_export()?;
    let settings = realm
        .as_object_mut()
        .ok_or("realm export is not an object")?;
    settings.remove("loginTheme");
    settings.remove("emailTheme");
    let keycloak = KeycloakTestContainer::start(PRODUCT, serde_json::to_vec(&realm)?).await?;
    let config: BaukitConfig<ProductConfig> =
        ConfigLoader::new("local-realm-test", Environment::Local)?
            .local_file(product_root().join("config/local.toml"))
            .without_dotenv()
            .load()?;
    let mut auth = config.product.auth;
    assert!(auth.issuer.ends_with(&format!("/realms/{PRODUCT}")));
    auth.issuer = keycloak.issuer();
    Ok((keycloak, auth))
}

{% if context.auth_oidc %}#[tokio::test]
#[ignore = "requires Docker Keycloak"]
async fn the_backend_service_account_deletes_a_user_of_the_local_realm()
-> Result<(), Box<dyn Error>> {
    let (keycloak, mut auth) = start_product_realm().await?;
    assert_eq!(auth.provider, AuthProvider::Oidc);
    auth.identity_admin_base_url = keycloak.base_url().to_owned();
{% if context.web or context.mobile %}    let client_id = {% if context.web or context.pwa %}format!("{PRODUCT}-web"){% else %}"{{ context.mobile_client_id }}"{% endif %};
    let token = keycloak
        .access_token(&KeycloakLogin {
            {% if context.web or context.pwa %}client_id: &client_id{% else %}client_id{% endif %},
            redirect_uri: &registered_redirect({% if context.web or context.pwa %}&client_id{% else %}client_id{% endif %})?,
            username: "test",
            password: "development-password",
            scope: "openid",
        })
        .await?;
    let principal = auth_verifier(&auth, STARTUP_BUDGET)
        .await?
        .verify(&token)
        .await?;
    let subject = principal.subject().to_owned();
    assert_eq!(keycloak.user_id("test").await?, Some(subject.clone()));
{% else %}    let subject = keycloak
        .user_id("test")
        .await?
        .ok_or("the realm has no user `test`")?;
{% endif %}
    let deleter = identity_deleter(&auth, Environment::Local)?;
    assert_eq!(deleter.delete_account(&subject).await, Ok(()));
    assert_eq!(keycloak.user_id("test").await?, None);
    assert_eq!(
        deleter.delete_account(&subject).await,
        Ok(()),
        "a retried erasure must accept that the user is gone"
    );
    Ok(())
}
{% else %}fn token_claims(token: &str) -> Result<Value, Box<dyn Error>> {
    let payload = token.split('.').nth(1).ok_or("token has no payload")?;
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?)
}

#[tokio::test]
#[ignore = "requires Docker Keycloak"]
async fn local_realm_issues_{{ context.auth_provider }}_shaped_tokens_for_the_production_verifier()
-> Result<(), Box<dyn Error>> {
    let (keycloak, mut auth) = start_product_realm().await?;
    assert_eq!(auth.provider, AuthProvider::{{ "Clerk" if context.auth_clerk else "Workos" }});
    auth.jwks_uri = Some(keycloak.jwks_uri());
    let token = keycloak
        .access_token(&KeycloakLogin {
            client_id: &format!("{PRODUCT}-local"),
            redirect_uri: "http://127.0.0.1:{{ context.local_callback_port }}/callback",
            username: "test",
            password: "development-password",
            scope: "openid",
        })
        .await?;
    let claims = token_claims(&token)?;
    assert!(claims.get("aud").is_none(), "{claims}");
    assert!(claims["sub"].is_string());
    assert!(claims["sid"].is_string());
{% if context.auth_clerk %}    assert_eq!(claims["azp"], format!("{PRODUCT}-local"));
    assert_eq!(claims["v"], 2);
    assert_eq!(
        claims["o"],
        serde_json::json!({"id": "org_local", "rol": "admin", "slg": "local"})
    );
    assert!(
        claims[baukit_auth::CLERK_SIGN_IN_TIME_CLAIM].is_u64(),
        "{claims}"
    );
    assert_eq!(
        claims[baukit_auth::CLERK_SIGN_IN_TIME_CLAIM],
        claims["auth_time"]
    );
{% else %}    assert_eq!(claims["client_id"], auth.client_id.as_str());
    assert_eq!(claims["org_id"], "org_local");
    assert_eq!(claims["role"], "admin");
    assert_eq!(
        claims["permissions"],
        serde_json::json!(["items:read", "items:write"])
    );
{% endif %}
    let principal = auth_verifier(&auth, STARTUP_BUDGET)
        .await?
        .verify(&token)
        .await?;
    assert_eq!(Some(principal.subject()), claims["sub"].as_str());
    assert_eq!(principal.organization(), Some("org_local"));
    assert_eq!(principal.issuer(), Some(keycloak.issuer().as_str()));
{% if context.auth_clerk %}    assert_eq!(
        principal.authenticated_at().map(|at| at.as_second()),
        claims[baukit_auth::CLERK_SIGN_IN_TIME_CLAIM].as_i64()
    );
{% endif %}
{% if context.auth_clerk %}    let other = baukit_auth::WorkOsVerifier::from_jwks_uri(
        keycloak.issuer(),
        "client_{{ context.app_crate }}_local",
        keycloak.jwks_uri(),
    )?;
    let expected = VerificationError::WrongClientId;
{% else %}    let other = baukit_auth::ClerkVerifier::from_jwks_uri(
        keycloak.issuer(),
        ["http://localhost:{{ context.web_port }}"],
        keycloak.jwks_uri(),
    )?;
    let expected = VerificationError::WrongAuthorizedParty;
{% endif %}    let error = other
        .verify(&token)
        .await
        .expect_err("the other provider's verifier accepted a local token");
    assert_eq!(
        std::mem::discriminant(&error),
        std::mem::discriminant(&expected)
    );
    Ok(())
}
{% endif %}