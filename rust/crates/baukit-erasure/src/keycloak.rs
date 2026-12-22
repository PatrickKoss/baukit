use crate::egress::{
    MissingUserDialect, bearer, deletion_outcome, endpoint_client, is_loopback, status, success,
    transport_error, user_url,
};
use crate::{IdentityAccountDeleter, IdentityDeletionError};
use axum::http::{Method, StatusCode};
use baukit_auth::client_auth::{ClientAuth, OAuthClient, OAuthClientError};
use baukit_config::Secret;
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_egress::{EgressRequest, GuardedClient};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;

/// Upper bound for how long a token is reused, whatever `expires_in` claims.
const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// Tokens are replaced this long before `expires_in` elapses.
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(30);

/// Confidential service-account configuration.
#[derive(Clone, Debug)]
pub struct KeycloakDeletionConfig {
    /// Keycloak base URL, including any deployment prefix.
    pub base_url: String,
    /// Product realm.
    pub realm: String,
    /// Confidential backend client with manage-users.
    pub client_id: String,
    /// How that client authenticates. `none` is refused.
    pub client_auth: ClientAuth,
    /// Explicit development-only permission to use HTTP.
    pub allow_local_http: bool,
}

/// Dedicated Keycloak admin client that reaches only the configured base URL's
/// scheme, host and port, with no proxy or redirects.
#[derive(Clone)]
pub struct KeycloakAccountDeleter {
    client: GuardedClient,
    oauth: Box<OAuthClient>,
    base: Url,
    config: KeycloakDeletionConfig,
    token: Arc<Mutex<Option<CachedToken>>>,
}
struct CachedToken {
    value: Secret<String>,
    expiry: Instant,
}
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
}
#[derive(Deserialize)]
struct DiscoveryDocument {
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

impl KeycloakAccountDeleter {
    /// Validates configuration and constructs the private-network client.
    ///
    /// # Errors
    ///
    /// [`IdentityDeletionError::Permanent`] for an unparsable or non-HTTPS base URL (HTTP only
    /// with `allow_local_http` on a loopback host), a URL with credentials, query or fragment, an
    /// empty realm, client id or client secret, the client authentication method `none`, or when the egress client cannot be built.
    pub fn new(config: KeycloakDeletionConfig) -> Result<Self, IdentityDeletionError> {
        let base = Url::parse(&config.base_url).map_err(|_| IdentityDeletionError::Permanent)?;
        let local_http = base.scheme() == "http" && is_loopback(&base) && config.allow_local_http;
        if !(base.scheme() == "https" || local_http)
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || config.realm.is_empty()
            || config.client_id.is_empty()
            || config.client_auth.check_confidential().is_err()
        {
            return Err(IdentityDeletionError::Permanent);
        }
        let client = endpoint_client(&base)?;
        let oauth = OAuthClient::new(
            client.clone(),
            &config.client_id,
            config.client_auth.clone(),
        )
        .map_err(|_| IdentityDeletionError::Permanent)?;
        Ok(Self {
            client,
            oauth: Box::new(oauth),
            base,
            config,
            token: Arc::new(Mutex::new(None)),
        })
    }
    fn url(&self, parts: &[&str]) -> Result<Url, IdentityDeletionError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| IdentityDeletionError::Permanent)?
            .pop_if_empty()
            .extend(parts);
        Ok(url)
    }
    async fn token(&self) -> Result<String, IdentityDeletionError> {
        let mut cached = self.token.lock().await;
        if let Some(token) = &*cached
            && SystemClock.instant() < token.expiry
        {
            return Ok(token.value.expose().clone());
        }
        let endpoint = self.url(&[
            "realms",
            &self.config.realm,
            "protocol",
            "openid-connect",
            "token",
        ])?;
        let response = self
            .oauth
            .post_form(&endpoint, &[("grant_type", "client_credentials")])
            .await
            .map_err(|error| match error {
                OAuthClientError::Request(error) => transport_error(&error),
                _ => IdentityDeletionError::Retryable,
            })?;
        let token: TokenResponse = serde_json::from_slice(response.body())
            .map_err(|_| IdentityDeletionError::Retryable)?;
        if token.access_token.is_empty() {
            return Err(IdentityDeletionError::Retryable);
        }
        let reuse_for = Duration::from_secs(token.expires_in)
            .min(MAX_TOKEN_LIFETIME)
            .saturating_sub(TOKEN_REFRESH_MARGIN);
        let expiry = SystemClock
            .instant()
            .checked_add(reuse_for)
            .ok_or(IdentityDeletionError::Retryable)?;
        *cached = Some(CachedToken {
            value: Secret::new(token.access_token.clone()),
            expiry,
        });
        Ok(token.access_token)
    }
}
impl IdentityAccountDeleter for KeycloakAccountDeleter {
    async fn delete_account(&self, subject: &str) -> Result<(), IdentityDeletionError> {
        let url = user_url(
            &self.base,
            &["admin", "realms", &self.config.realm, "users"],
            subject,
        )?;
        let request =
            EgressRequest::new(Method::DELETE, url).with_headers(bearer(&self.token().await?)?);
        let response = status(&self.client, request).await?;
        if response.0 == StatusCode::UNAUTHORIZED {
            *self.token.lock().await = None;
            return Err(IdentityDeletionError::Retryable);
        }
        deletion_outcome(MissingUserDialect::Keycloak, &response)
    }

    async fn probe(&self) -> Result<(), IdentityDeletionError> {
        let discovery = self.url(&[
            "realms",
            &self.config.realm,
            ".well-known",
            "openid-configuration",
        ])?;
        let response = success(&self.client, EgressRequest::new(Method::GET, discovery)).await?;
        let document: DiscoveryDocument = serde_json::from_slice(response.body())
            .map_err(|_| IdentityDeletionError::Retryable)?;
        self.config
            .client_auth
            .check_supported(document.token_endpoint_auth_methods_supported.as_deref())
            .map_err(|error| {
                tracing::error!(%error, "Keycloak account deletion cannot authenticate");
                IdentityDeletionError::Permanent
            })?;
        self.token().await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baukit_config::LiveSecret;

    #[test]
    fn requires_https_and_redacts_secret() {
        let mut config = KeycloakDeletionConfig {
            base_url: "http://localhost".into(),
            realm: "test".into(),
            client_id: "backend".into(),
            client_auth: ClientAuth::ClientSecretBasic {
                client_secret: LiveSecret::fixed(Secret::new("secret".into())),
            },
            allow_local_http: false,
        };
        assert!(KeycloakAccountDeleter::new(config.clone()).is_err());
        config.allow_local_http = true;
        assert!(KeycloakAccountDeleter::new(config.clone()).is_ok());
        config.base_url = "http://keycloak.internal".into();
        assert!(KeycloakAccountDeleter::new(config.clone()).is_err());
        assert!(!format!("{config:?}").contains("\"secret\""));
        config.base_url = "https://user:pass@example.com".into();
        assert!(KeycloakAccountDeleter::new(config.clone()).is_err());
        config.base_url = "https://keycloak.example".into();
        assert!(KeycloakAccountDeleter::new(config.clone()).is_ok());
        config.client_auth = ClientAuth::None;
        assert!(KeycloakAccountDeleter::new(config).is_err());
    }
}
