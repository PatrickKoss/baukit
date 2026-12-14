use std::{fmt, sync::Arc, time::Duration};

use axum::http::{HeaderMap, HeaderValue, StatusCode, header::ACCEPT};
use baukit_egress::{EgressError, EgressRequest, GuardedClient};
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::client_auth::{ClientAuthError, OAuthClient, OAuthClientError, OAuthErrorCode};
use crate::startup::{RetryFailure, loggable_url, retry_within};
use crate::{OidcConfig, OidcVerifier, VerificationError};

use super::config::{BrowserSessionConfig, BrowserSessionConfigError};

/// Tokens from one token-endpoint response.
pub struct TokenSet {
    pub(crate) access_token: Zeroizing<String>,
    pub(crate) expires_in: Duration,
    pub(crate) refresh_token: Option<Zeroizing<String>>,
    pub(crate) refresh_expires_in: Option<Duration>,
    pub(crate) id_token: Option<Zeroizing<String>>,
}

/// IdP token client port.
pub trait IdentityProvider: Send + Sync + 'static {
    fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send;
    fn refresh(
        &self,
        refresh_token: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send;
    /// Revokes a refresh token per RFC 7009. A no-op without a revocation endpoint.
    fn revoke(&self, refresh_token: &str) -> impl Future<Output = Result<(), IdpError>> + Send;
    /// Verifies an ID token from a direct token response and returns its subject.
    fn subject(&self, id_token: &str) -> impl Future<Output = Result<String, IdpError>> + Send;
    fn end_session_url(&self, id_token: Option<&str>) -> Option<String>;
}

impl<P: IdentityProvider + ?Sized> IdentityProvider for Arc<P> {
    fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send {
        P::exchange(self, code, code_verifier, redirect_uri)
    }

    fn refresh(
        &self,
        refresh_token: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send {
        P::refresh(self, refresh_token)
    }

    fn revoke(&self, refresh_token: &str) -> impl Future<Output = Result<(), IdpError>> + Send {
        P::revoke(self, refresh_token)
    }

    fn subject(&self, id_token: &str) -> impl Future<Output = Result<String, IdpError>> + Send {
        P::subject(self, id_token)
    }

    fn end_session_url(&self, id_token: Option<&str>) -> Option<String> {
        P::end_session_url(self, id_token)
    }
}

/// Failure of an IdP call.
#[derive(Debug, thiserror::Error)]
pub enum IdpError {
    #[error("the IdP rejected the grant")]
    InvalidGrant,
    #[error("the IdP is unavailable")]
    Unavailable(#[source] EgressError),
    /// The client's credential or registration is at fault, not the grant.
    #[error("the IdP did not accept this OAuth client")]
    ClientRefused(#[source] OAuthClientError),
    #[error("the IdP signing keys are unavailable")]
    KeysUnavailable(#[source] VerificationError),
    #[error("the IdP response is invalid: {0}")]
    InvalidResponse(&'static str),
    #[error("the ID token failed verification")]
    InvalidIdToken(#[source] VerificationError),
}

/// Checks ID tokens against the issuer JWKS with the shared [`OidcVerifier`].
pub(crate) struct IdTokenVerifier {
    verifier: OidcVerifier,
}

impl IdTokenVerifier {
    pub(crate) fn new(
        issuer: &str,
        client_id: &str,
        jwks_uri: &str,
        request_timeout: Duration,
    ) -> Result<Self, IdpDiscoveryError> {
        let config = OidcConfig::new(issuer, client_id)
            .and_then(|config| config.with_client_id(client_id))
            .and_then(|config| config.with_request_timeout(request_timeout))
            .map_err(|_| IdpDiscoveryError::InvalidDocument)?;
        let verifier = OidcVerifier::from_jwks_uri(config, jwks_uri)
            .map_err(|_| IdpDiscoveryError::InvalidDocument)?;
        Ok(Self { verifier })
    }

    pub(crate) async fn subject(&self, id_token: &str) -> Result<String, IdpError> {
        match self.verifier.verify_exchanged_id_token(id_token).await {
            Ok(principal) => Ok(principal.subject().to_owned()),
            Err(error) if error.is_unavailable() => Err(IdpError::KeysUnavailable(error)),
            Err(error) => Err(IdpError::InvalidIdToken(error)),
        }
    }
}

#[derive(Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    token_endpoint: String,
    jwks_uri: String,
    revocation_endpoint: Option<String>,
    end_session_endpoint: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    refresh_expires_in: Option<u64>,
    id_token: Option<String>,
}

/// OIDC token client that sends every request through [`GuardedClient`].
pub struct OidcTokenClient {
    client: OAuthClient,
    id_tokens: IdTokenVerifier,
    issuer: String,
    token_endpoint: Url,
    revocation_endpoint: Option<Url>,
    end_session_endpoint: Option<Url>,
    post_logout_redirect_uri: Option<String>,
}

impl fmt::Debug for OidcTokenClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OidcTokenClient")
            .field("issuer", &self.issuer)
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

/// Failure to discover the IdP's endpoints at startup.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IdpDiscoveryError {
    /// The configuration cannot form an egress client.
    #[error(transparent)]
    Config(#[from] BrowserSessionConfigError),
    /// The egress client could not be built.
    #[error("could not build the IdP egress client")]
    Client(#[source] baukit_egress::EgressClientError),
    /// The discovery request failed.
    #[error("OIDC discovery failed")]
    Request(#[source] EgressError),
    /// The discovery document is not valid JSON or lacks a token endpoint.
    #[error("OIDC discovery document is invalid")]
    InvalidDocument,
    /// The discovery document names another issuer.
    #[error("OIDC discovery document names another issuer")]
    IssuerMismatch,
    /// The IdP does not support the configured client authentication method.
    #[error(transparent)]
    ClientAuth(#[from] ClientAuthError),
    /// Discovery kept failing with transient errors until the startup budget ran out.
    #[error("OIDC discovery at {discovery_url} did not succeed within the startup budget")]
    BudgetExhausted {
        /// The discovery URL, without user info, query or fragment.
        discovery_url: String,
        /// The error of the last attempt.
        #[source]
        last: Box<IdpDiscoveryError>,
    },
}

impl IdpDiscoveryError {
    fn is_transient(&self) -> bool {
        matches!(self, Self::Request(error) if error.is_retryable())
    }
}

async fn fetch_discovery(
    client: &GuardedClient,
    discovery_url: &Url,
) -> Result<DiscoveryDocument, IdpDiscoveryError> {
    let response = client
        .execute(EgressRequest::get(discovery_url.clone()).with_headers(json_accept()))
        .await
        .map_err(IdpDiscoveryError::Request)?;
    serde_json::from_slice(response.body()).map_err(|_| IdpDiscoveryError::InvalidDocument)
}

pub(crate) fn client_with_own_breaker(
    config: &BrowserSessionConfig,
) -> Result<GuardedClient, IdpDiscoveryError> {
    GuardedClient::new("idp", config.egress_options()?).map_err(IdpDiscoveryError::Client)
}

impl OidcTokenClient {
    pub(crate) async fn discover(
        config: &BrowserSessionConfig,
    ) -> Result<Arc<Self>, IdpDiscoveryError> {
        Self::discover_through(&client_with_own_breaker(config)?, config).await
    }

    pub(crate) async fn discover_through(
        discovery: &GuardedClient,
        config: &BrowserSessionConfig,
    ) -> Result<Arc<Self>, IdpDiscoveryError> {
        let idp_base = config.idp_base();
        let mut discovery_url = idp_base.clone();
        discovery_url.set_path(&format!(
            "{}/.well-known/openid-configuration",
            idp_base.path().trim_end_matches('/')
        ));
        let document = retry_within(
            &discovery_url,
            config.startup_budget,
            IdpDiscoveryError::is_transient,
            || fetch_discovery(discovery, &discovery_url),
        )
        .await
        .map_err(|failure| match failure {
            RetryFailure::Permanent(error) => error,
            RetryFailure::Exhausted(error) => IdpDiscoveryError::BudgetExhausted {
                discovery_url: loggable_url(&discovery_url),
                last: Box::new(error),
            },
        })?;
        if document.issuer != config.issuer_text {
            return Err(IdpDiscoveryError::IssuerMismatch);
        }
        config
            .client_auth
            .check_supported(document.token_endpoint_auth_methods_supported.as_deref())?;
        let parse =
            |value: String| Url::parse(&value).map_err(|_| IdpDiscoveryError::InvalidDocument);
        let jwks_uri = parse(document.jwks_uri)?;
        if jwks_uri.origin() != idp_base.origin() {
            return Err(IdpDiscoveryError::InvalidDocument);
        }
        let id_tokens = IdTokenVerifier::new(
            &document.issuer,
            &config.client_id,
            jwks_uri.as_str(),
            config.request_timeout,
        )?;
        Ok(Arc::new(Self {
            client: OAuthClient::new(
                client_with_own_breaker(config)?,
                &config.client_id,
                config.client_auth.clone(),
            )?,
            id_tokens,
            issuer: document.issuer,
            token_endpoint: parse(document.token_endpoint)?,
            revocation_endpoint: document
                .revocation_endpoint
                .map(parse)
                .transpose()?
                .map(|endpoint| config.server_side(endpoint)),
            end_session_endpoint: document.end_session_endpoint.map(parse).transpose()?,
            post_logout_redirect_uri: config.post_logout_redirect_uri.clone(),
        }))
    }

    async fn token_request(&self, fields: &[(&str, &str)]) -> Result<TokenSet, IdpError> {
        let response = self
            .client
            .post_form(&self.token_endpoint, fields)
            .await
            .map_err(request_error)?;
        let tokens: TokenResponse = serde_json::from_slice(response.body())
            .map_err(|_| IdpError::InvalidResponse("token response is not valid JSON"))?;
        if tokens.access_token.is_empty() || tokens.expires_in == 0 {
            return Err(IdpError::InvalidResponse(
                "token response lacks an access token",
            ));
        }
        Ok(TokenSet {
            access_token: Zeroizing::new(tokens.access_token),
            expires_in: Duration::from_secs(tokens.expires_in),
            refresh_token: tokens.refresh_token.map(Zeroizing::new),
            refresh_expires_in: tokens
                .refresh_expires_in
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs),
            id_token: tokens.id_token.map(Zeroizing::new),
        })
    }
}

fn json_accept() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers
}

/// A `400` ends the session, except when its error code blames the client.
fn request_error(error: OAuthClientError) -> IdpError {
    match error {
        OAuthClientError::Rejected {
            error: OAuthErrorCode::UnauthorizedClient | OAuthErrorCode::UnsupportedGrantType,
            ..
        } => IdpError::ClientRefused(error),
        OAuthClientError::Rejected {
            status: StatusCode::BAD_REQUEST,
            ..
        }
        | OAuthClientError::Request(EgressError::Status {
            status: StatusCode::BAD_REQUEST,
            ..
        }) => IdpError::InvalidGrant,
        OAuthClientError::Request(error) => IdpError::Unavailable(error),
        OAuthClientError::Rejected { .. }
        | OAuthClientError::Credential(_)
        | OAuthClientError::ClientRefused { .. } => IdpError::ClientRefused(error),
    }
}

impl IdentityProvider for OidcTokenClient {
    async fn exchange(
        &self,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
    ) -> Result<TokenSet, IdpError> {
        self.token_request(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", code_verifier),
            ("redirect_uri", redirect_uri),
        ])
        .await
    }

    async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        self.token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ])
        .await
    }

    async fn revoke(&self, refresh_token: &str) -> Result<(), IdpError> {
        let Some(endpoint) = &self.revocation_endpoint else {
            return Ok(());
        };
        self.client
            .post_form(
                endpoint,
                &[
                    ("token", refresh_token),
                    ("token_type_hint", "refresh_token"),
                ],
            )
            .await
            .map_err(request_error)?;
        Ok(())
    }

    fn subject(&self, id_token: &str) -> impl Future<Output = Result<String, IdpError>> + Send {
        self.id_tokens.subject(id_token)
    }

    fn end_session_url(&self, id_token: Option<&str>) -> Option<String> {
        let mut url = self.end_session_endpoint.clone()?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("client_id", self.client.client_id());
            if let Some(id_token) = id_token {
                query.append_pair("id_token_hint", id_token);
            }
            if let Some(redirect) = &self.post_logout_redirect_uri {
                query.append_pair("post_logout_redirect_uri", redirect);
            }
        }
        Some(url.into())
    }
}
