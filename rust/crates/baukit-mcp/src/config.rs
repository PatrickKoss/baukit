use std::time::Duration;

use baukit_auth::{OidcConfigError, client_auth::ClientAuth};
use baukit_ratelimit::{Quota, QuotaError};
use http::uri::Authority;
use serde::{Deserialize, Serialize};
use url::Url;

const DEFAULT_BODY_LIMIT: usize = 32 * 1024;

/// Product configuration for one MCP resource at `/mcp`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    pub enabled: bool,
    pub resource_url: String,
    pub issuer: String,
    /// Clerk OAuth clients whose tokens are accepted. Each must be dedicated to this resource,
    /// because Clerk tokens are not checked against an audience. Empty accepts every client whose
    /// token grants all of `required_scopes`.
    pub oauth_client_ids: Vec<String>,
    /// Scopes every token must grant when Clerk clients register dynamically. The verifier does
    /// not check them when `oauth_client_ids` has an entry.
    pub required_scopes: Vec<String>,
    /// Optional key-fetch URL, including an internal HTTP endpoint.
    /// Token issuer checks and public discovery still use `issuer`.
    pub jwks_uri: Option<String>,
    pub introspection_client_id: Option<String>,
    #[serde(skip_serializing)]
    pub introspection_client_auth: Option<ClientAuth>,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub max_request_body_bytes: usize,
    pub requests_per_minute: u64,
    /// Requests per minute for one resolved product user, counted after the
    /// [`AuthenticationPolicy`](crate::AuthenticationPolicy) maps the verified identity.
    /// Bounds a user reached through several identities, API tokens or OAuth clients.
    /// `None` (the default) uses `requests_per_minute` for this bucket too.
    pub user_requests_per_minute: Option<u64>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            resource_url: String::new(),
            issuer: String::new(),
            oauth_client_ids: Vec::new(),
            required_scopes: Vec::new(),
            jwks_uri: None,
            introspection_client_id: None,
            introspection_client_auth: None,
            allowed_hosts: Vec::new(),
            allowed_origins: Vec::new(),
            max_request_body_bytes: DEFAULT_BODY_LIMIT,
            requests_per_minute: 60,
            user_requests_per_minute: None,
        }
    }
}

impl McpConfig {
    /// Rejects ambiguous URLs, empty host lists, and invalid limits before startup.
    ///
    /// # Errors
    ///
    /// [`McpConfigError::Invalid`] naming the first rejected field: a resource URL, issuer or
    /// allowed origin that is not HTTPS (or loopback HTTP) without credentials, query or
    /// fragment, a resource path other than `/mcp`, an invalid JWKS URL, a blank
    /// OAuth client ID, an empty or non-exact allowed host, an origin with a path, or a zero body limit.
    /// [`McpConfigError::Quota`] when `requests_per_minute` or `user_requests_per_minute` is not
    /// a valid quota.
    pub fn validate(&self) -> Result<(), McpConfigError> {
        let resource = endpoint(&self.resource_url)?;
        if resource.path() != "/mcp" {
            return Err(McpConfigError::Invalid("resource_url must have path /mcp"));
        }
        endpoint(&self.issuer)?;
        if let Some(uri) = &self.jwks_uri {
            let url = Url::parse(uri).map_err(|_| McpConfigError::Invalid("invalid JWKS URL"))?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(McpConfigError::Invalid(
                    "JWKS URL requires HTTP or HTTPS without credentials, query, or fragment",
                ));
            }
        }
        if self.oauth_client_ids.iter().any(|id| id.trim().is_empty()) {
            return Err(McpConfigError::Invalid(
                "oauth_client_ids must not contain a blank entry",
            ));
        }
        if self.allowed_hosts.is_empty() {
            return Err(McpConfigError::Invalid("allowed_hosts must not be empty"));
        }
        for host in &self.allowed_hosts {
            let authority: Authority = host
                .parse()
                .map_err(|_| McpConfigError::Invalid("invalid allowed host"))?;
            if authority.host().contains('*')
                || host.contains('@')
                || host.to_ascii_lowercase() != *host
            {
                return Err(McpConfigError::Invalid(
                    "allowed hosts must be exact lowercase authorities",
                ));
            }
        }
        for origin in &self.allowed_origins {
            let url = endpoint(origin)?;
            if url.origin().ascii_serialization() != *origin {
                return Err(McpConfigError::Invalid(
                    "allowed origins must be exact origins without a path",
                ));
            }
        }
        if self.max_request_body_bytes == 0 {
            return Err(McpConfigError::Invalid(
                "max_request_body_bytes must be positive",
            ));
        }
        self.quota()?;
        self.user_quota()?;
        Ok(())
    }

    pub(crate) fn quota(&self) -> Result<Quota, QuotaError> {
        per_minute(self.requests_per_minute)
    }

    pub(crate) fn user_quota(&self) -> Result<Quota, QuotaError> {
        per_minute(
            self.user_requests_per_minute
                .unwrap_or(self.requests_per_minute),
        )
    }

    pub(crate) fn metadata_url(&self) -> Result<String, McpConfigError> {
        let mut url = endpoint(&self.resource_url)?;
        url.set_path("/.well-known/oauth-protected-resource");
        Ok(url.to_string())
    }

    /// Builds RFC 9728 metadata without deriving public URLs from request headers.
    pub fn metadata(&self, scopes: Vec<String>) -> ProtectedResourceMetadata {
        ProtectedResourceMetadata {
            resource: self.resource_url.clone(),
            authorization_servers: vec![self.issuer.clone()],
            bearer_methods_supported: vec!["header".to_owned()],
            scopes_supported: scopes,
        }
    }
}

fn per_minute(requests: u64) -> Result<Quota, QuotaError> {
    Quota::new(requests, Duration::from_secs(60), 0)
}

pub(crate) fn endpoint(value: &str) -> Result<Url, McpConfigError> {
    let url = Url::parse(value).map_err(|_| McpConfigError::Invalid("invalid absolute URL"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || url.scheme() == "http" && local)
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(McpConfigError::Invalid(
            "URLs require HTTPS, or loopback HTTP, without credentials, query, or fragment",
        ));
    }
    Ok(url)
}

/// OAuth protected resource discovery document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ProtectedResourceMetadata {
    pub resource: String,
    pub authorization_servers: Vec<String>,
    pub bearer_methods_supported: Vec<String>,
    /// Left out of the document when empty, as RFC 9728 section 3.2 requires.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes_supported: Vec<String>,
}

/// Startup configuration failure.
#[derive(Debug, thiserror::Error)]
pub enum McpConfigError {
    #[error("invalid MCP configuration: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    ToolLabel(#[from] crate::ToolLabelError),
    #[error(transparent)]
    Oidc(#[from] OidcConfigError),
    #[error(transparent)]
    Verification(#[from] baukit_auth::VerificationError),
    #[error(transparent)]
    Quota(#[from] QuotaError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use baukit_config::{LiveSecret, Secret};

    fn valid() -> McpConfig {
        McpConfig {
            resource_url: "https://mcp.example/mcp".into(),
            issuer: "https://identity.example/realms/product".into(),
            allowed_hosts: vec!["mcp.example".into()],
            ..Default::default()
        }
    }

    #[test]
    fn serialized_defaults_round_trip_without_the_secret() {
        let mut config = valid();
        config.introspection_client_auth = Some(ClientAuth::ClientSecretBasic {
            client_secret: LiveSecret::fixed(Secret::new("hidden".into())),
        });
        let value = serde_json::to_value(&config).expect("serialize");
        assert!(value.get("introspection_client_auth").is_none());
        let restored: McpConfig = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored.resource_url, config.resource_url);
        assert_eq!(restored.requests_per_minute, config.requests_per_minute);
        assert_eq!(restored.user_requests_per_minute, None);

        config.user_requests_per_minute = Some(30);
        let value = serde_json::to_value(&config).expect("serialize");
        assert_eq!(value["user_requests_per_minute"], 30);
        let restored: McpConfig = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored.user_requests_per_minute, Some(30));
    }

    #[test]
    fn user_quota_falls_back_to_the_identity_quota_and_is_validated() {
        let config = valid();
        assert_eq!(
            config.user_quota().expect("valid"),
            config.quota().expect("valid")
        );
        let limited = McpConfig {
            user_requests_per_minute: Some(5),
            ..config.clone()
        };
        assert!(limited.validate().is_ok());
        assert_eq!(
            limited.user_quota().expect("valid"),
            per_minute(5).expect("valid")
        );
        let zero = McpConfig {
            user_requests_per_minute: Some(0),
            ..config
        };
        assert!(matches!(zero.validate(), Err(McpConfigError::Quota(_))));
    }

    #[test]
    fn internal_jwks_urls_are_separate_from_public_issuer_validation() {
        let mut config = valid();
        config.jwks_uri =
            Some("http://keycloak:8080/realms/product/protocol/openid-connect/certs".into());
        assert!(config.validate().is_ok());
        assert_eq!(
            config
                .metadata(vec!["items:read".into()])
                .authorization_servers,
            ["https://identity.example/realms/product"]
        );
        for uri in [
            "",
            "file:///keys.json",
            "ftp://keys.example/jwks",
            "https://user:secret@keys.example/jwks",
            "https://keys.example/jwks?secret=x",
            "https://keys.example/jwks#fragment",
        ] {
            config.jwks_uri = Some(uri.into());
            assert!(config.validate().is_err(), "{uri}");
        }
    }

    #[test]
    fn scopes_are_registry_metadata_and_not_a_configuration_field() {
        let error = serde_json::from_value::<McpConfig>(
            serde_json::json!({"scopes_supported": ["items:read"]}),
        )
        .expect_err("unknown configuration fields must fail");
        assert!(error.to_string().contains("scopes_supported"));
        assert_eq!(
            valid().metadata(vec!["items:read".into()]).scopes_supported,
            ["items:read"]
        );
    }

    #[test]
    fn oauth_clients_are_a_list_without_blank_entries() {
        let error =
            serde_json::from_value::<McpConfig>(serde_json::json!({"oauth_client_id": "client_a"}))
                .expect_err("the key for a single client must fail");
        assert!(error.to_string().contains("`oauth_client_id`"));

        let mut config = valid();
        config.oauth_client_ids = vec!["client_a".into(), "client_b".into()];
        assert!(config.validate().is_ok());
        for blank in ["", " "] {
            config.oauth_client_ids = vec!["client_a".into(), blank.into()];
            let error = config.validate().expect_err("blank client ID");
            assert!(error.to_string().contains("oauth_client_ids"), "{error}");
        }
    }

    #[test]
    fn invalid_urls_allowlists_and_limits_fail_at_startup() {
        let config = valid();
        assert!(config.validate().is_ok());
        for resource in [
            "http://mcp.example/mcp",
            "https://mcp.example/other",
            "https://user:secret@mcp.example/mcp",
            "https://mcp.example/mcp?token=x",
            "https://mcp.example/mcp#fragment",
        ] {
            assert!(
                McpConfig {
                    resource_url: resource.into(),
                    ..config.clone()
                }
                .validate()
                .is_err(),
                "{resource}"
            );
        }
        for hosts in [
            vec![],
            vec!["*.example".into()],
            vec!["user@mcp.example".into()],
            vec!["MCP.EXAMPLE".into()],
        ] {
            assert!(
                McpConfig {
                    allowed_hosts: hosts,
                    ..config.clone()
                }
                .validate()
                .is_err()
            );
        }
        for origin in [
            "null",
            "https://client.example/path",
            "https://client.example/",
            "http://remote.example",
        ] {
            assert!(
                McpConfig {
                    allowed_origins: vec![origin.into()],
                    ..config.clone()
                }
                .validate()
                .is_err(),
                "{origin}"
            );
        }
        assert!(
            McpConfig {
                max_request_body_bytes: 0,
                ..config.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            McpConfig {
                requests_per_minute: 0,
                ..config
            }
            .validate()
            .is_err()
        );
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            assert!(
                McpConfig {
                    resource_url: format!("http://{host}:8080/mcp"),
                    issuer: format!("http://{host}:8081/realms/product"),
                    allowed_hosts: vec![format!("{host}:8080")],
                    ..Default::default()
                }
                .validate()
                .is_ok()
            );
        }
    }
}
