use crate::{AuthConfig, AuthProvider};
use baukit_auth::{
    ClerkVerifier, OidcConfig, OidcVerifier, PrincipalClaimMapping, ProviderVerifier,
    WorkOsVerifier,
};
use std::{error::Error, sync::Arc, time::Duration};

pub async fn auth_verifier(
    config: &AuthConfig,
    startup_budget: Duration,
) -> Result<Arc<ProviderVerifier>, Box<dyn Error>> {
    match config.provider {
        AuthProvider::Oidc => {
            let mut oidc = OidcConfig::new(&config.issuer, &config.audience)?
                .with_clock_skew(Duration::ZERO)
                .with_principal_claims(PrincipalClaimMapping::new().client_id_claim("azp"))
                .with_startup_budget(startup_budget)?;
            if !config.authorized_parties.is_empty() {
                oidc = oidc.with_allowed_clients(config.authorized_parties.clone())?;
            }
            let first_party = first_party_clients(config);
            if !first_party.is_empty() {
                oidc = oidc.with_first_party_clients(first_party)?;
            }
            if let Some(uri) = &config.jwks_uri {
                oidc = oidc.with_jwks_uri(uri)?;
            }
            Ok(Arc::new(OidcVerifier::discover(oidc).await?.into()))
        }
        AuthProvider::Clerk => {
            let verifier = match &config.jwks_uri {
                Some(uri) => ClerkVerifier::from_jwks_uri(
                    &config.issuer,
                    config.authorized_parties.clone(),
                    uri,
                )?,
                None => ClerkVerifier::new(&config.issuer, config.authorized_parties.clone())?,
            };
            if config.allow_missing_azp {
                return Ok(Arc::new(verifier.allow_missing_authorized_party().into()));
            }
            Ok(Arc::new(verifier.into()))
        }
        AuthProvider::Workos => {
            let verifier = match &config.jwks_uri {
                Some(uri) => WorkOsVerifier::from_jwks_uri(&config.issuer, &config.client_id, uri)?,
                None => WorkOsVerifier::with_issuer(&config.issuer, &config.client_id)?,
            };
            Ok(Arc::new(verifier.into()))
        }
    }
}

fn first_party_clients(config: &AuthConfig) -> Vec<String> {
    let browser = &config.browser_session;
    let browser = browser.enabled.then(|| browser.client_id.clone());
    let listed = config.first_party_clients.iter().cloned();
    listed.chain(browser).collect()
}
{% if context.mcp %}
pub async fn mcp_verifier(
    auth: &AuthConfig,
    config: &baukit_mcp::McpConfig,
    startup_budget: Duration,
) -> Result<Arc<ProviderVerifier>, Box<dyn Error>> {
    if auth.provider == AuthProvider::Clerk {
        let clients = &config.oauth_client_ids;
        let any_client = clients.is_empty();
        let jwks = config.jwks_uri.as_deref();
        let verifier: Arc<ProviderVerifier> = match (any_client, jwks) {
            (false, Some(uri)) => Arc::new(
                baukit_auth::ClerkOAuthVerifier::from_jwks_uri(&config.issuer, clients, uri)?
                    .into(),
            ),
            (false, None) => {
                Arc::new(baukit_auth::ClerkOAuthVerifier::new(&config.issuer, clients)?.into())
            }
            (true, Some(uri)) => Arc::new(
                baukit_auth::ClerkMcpVerifier::from_jwks_uri(
                    &config.issuer,
                    config.required_scopes.clone(),
                    uri,
                )?
                .into(),
            ),
            (true, None) => Arc::new(
                baukit_auth::ClerkMcpVerifier::new(&config.issuer, config.required_scopes.clone())?
                    .into(),
            ),
        };
        return Ok(verifier);
    }
    let mapping = PrincipalClaimMapping::new()
        .client_id_claim(if auth.provider == AuthProvider::Oidc {
            "azp"
        } else {
            "client_id"
        })
        .organization_claim("org_id");
    let mut oidc = OidcConfig::new(&config.issuer, &config.resource_url)?
        .with_clock_skew(Duration::ZERO)
        .with_principal_claims(mapping)
        .with_startup_budget(startup_budget)?;
    let jwks = config.jwks_uri.clone().or_else(|| match auth.provider {
        AuthProvider::Oidc => None,
        AuthProvider::Clerk => Some(format!(
            "{}/.well-known/jwks.json",
            config.issuer.trim_end_matches('/')
        )),
        AuthProvider::Workos => Some(format!(
            "{}/oauth2/jwks",
            config.issuer.trim_end_matches('/')
        )),
    });
    if let Some(uri) = jwks {
        oidc = oidc.with_jwks_uri(uri)?;
    }
    Ok(Arc::new(OidcVerifier::discover(oidc).await?.into()))
}

pub fn mcp_policy(
    auth: &AuthConfig,
    config: &baukit_mcp::McpConfig,
) -> Result<baukit_mcp::SelectedPolicy<impl baukit_mcp::AuthenticationPolicy>, Box<dyn Error>> {
    match (
        &config.introspection_client_id,
        &config.introspection_client_auth,
    ) {
        (None, None) => Ok(baukit_mcp::SelectedPolicy::Product(
            {{ context.app_crate }}_mcp::authentication_policy(),
        )),
        (Some(id), Some(client_auth)) if auth.provider == AuthProvider::Oidc => {
            Ok(baukit_mcp::KeycloakIntrospectionPolicy::new(
                baukit_mcp::KeycloakIntrospectionConfig::new(
                    &config.issuer,
                    id,
                    client_auth.clone(),
                ),
            )?
            .into())
        }
        _ => Err(
            "MCP introspection requires an OIDC Keycloak issuer, client ID and client_auth".into(),
        ),
    }
}
{% endif %}