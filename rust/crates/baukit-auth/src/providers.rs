use std::future::Future;

use reqwest::Url;
use thiserror::Error;

use crate::{
    IdentityVerifier, OidcConfig, OidcConfigError, OidcVerifier, Principal, VerificationError,
};

const WORKOS_ISSUER: &str = "https://api.workos.com/";
const WORKOS_JWKS_BASE: &str = "https://api.workos.com/sso/jwks/";

/// Clerk session-token verification with authorized-party checks.
///
/// Clerk session tokens carry no `aud` claim by default. A token with one, from a
/// Clerk token template, is refused unless [`ClerkVerifier::with_audiences`] names
/// one of its audiences. Tokens must carry an `azp` from the configured allowlist.
/// Clerk sets `azp` from the request `Origin` and omits it when that header is
/// empty, as it is for native apps;
/// [`ClerkVerifier::allow_missing_authorized_party`] accepts such tokens. A token
/// with a `client_id` claim or the header `typ: at+jwt` is an OAuth access token
/// and is refused; [`ClerkOAuthVerifier`] and [`ClerkMcpVerifier`] verify those. A
/// machine-to-machine token, whose subject starts with `mch_`, is refused too.
/// Clerk's version 2 active organization claim is mapped from `o.id`.
/// [`CLERK_SIGN_IN_TIME_CLAIM`](crate::CLERK_SIGN_IN_TIME_CLAIM) sets
/// [`Principal::authenticated_at`].
#[derive(Clone, Debug)]
pub struct ClerkVerifier {
    inner: OidcVerifier,
}

impl ClerkVerifier {
    /// Uses the Clerk instance's Frontend API URL as issuer and JWKS host.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] when the Frontend API URL is
    /// not a valid issuer or `authorized_parties` is empty or holds an empty value,
    /// and [`ProviderVerifierError::Verification`] when the egress client for the
    /// JWKS endpoint cannot be built.
    pub fn new<I, T>(
        frontend_api_url: impl AsRef<str>,
        authorized_parties: I,
    ) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = OidcConfig::clerk(frontend_api_url, authorized_parties)?;
        let jwks_uri = clerk_jwks_uri(&config)?;
        Self::from_config(config, jwks_uri.as_str())
    }

    /// Uses an explicit JWKS endpoint while retaining Clerk claim validation.
    ///
    /// This is useful for a private proxy, an emulator, or an integration test.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an invalid issuer or
    /// authorized-party list, and [`ProviderVerifierError::Verification`] with
    /// [`VerificationError::InvalidJwksUri`] when `jwks_uri` does not parse or with
    /// an egress error when the HTTP client cannot be built.
    pub fn from_jwks_uri<I, T>(
        frontend_api_url: impl AsRef<str>,
        authorized_parties: I,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = OidcConfig::clerk(frontend_api_url, authorized_parties)?;
        Self::from_config(config, jwks_uri.as_ref())
    }

    fn from_config(
        config: OidcConfig,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError> {
        Ok(Self {
            inner: OidcVerifier::from_jwks_uri(config, jwks_uri)?,
        })
    }

    /// Requires the token's `aud` claim to contain one of `audiences`. Without this call a
    /// token with an `aud` claim is refused.
    ///
    /// Call this when the Clerk token template writes `aud`.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] when `audiences` is empty or
    /// contains an empty string.
    pub fn with_audiences<I, T>(self, audiences: I) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = self.inner.config().clone().with_audiences(audiences)?;
        Ok(Self {
            inner: self.inner.with_config(config),
        })
    }

    /// Copies the named top-level string or boolean claims into [`Principal::profile_claims`].
    #[must_use]
    pub fn with_profile_claims<I, T>(self, claims: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = self.inner.config().clone().with_profile_claims(claims);
        Self {
            inner: self.inner.with_config(config),
        }
    }

    /// Also accepts tokens without `azp`, such as sessions from native apps.
    ///
    /// Any other Clerk application on the same instance can then mint an
    /// accepted token, so pair this with [`Self::with_audiences`] where possible.
    /// A present `azp` must still match the allowlist.
    #[must_use]
    pub fn allow_missing_authorized_party(self) -> Self {
        let config = self
            .inner
            .config()
            .clone()
            .allowing_missing_authorized_party();
        Self {
            inner: self.inner.with_config(config),
        }
    }

    /// Returns the Clerk issuer this verifier accepts.
    #[must_use]
    pub fn issuer(&self) -> &str {
        self.inner.issuer()
    }

    /// Verifies one Clerk session token.
    ///
    /// # Errors
    ///
    /// Fails like [`OidcVerifier::verify`].
    pub async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        self.inner.verify(token).await
    }

    pub(crate) fn into_oidc(self) -> OidcVerifier {
        self.inner
    }
}

impl IdentityVerifier for ClerkVerifier {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        ClerkVerifier::verify(self, token)
    }
}

/// Clerk OAuth JWT verification restricted to a list of pre-registered OAuth clients.
///
/// Clerk writes `aud` only when the instance includes it and the client asks for a
/// resource. This verifier does not check it and requires the signed `client_id` to be
/// in the list. List only clients that are dedicated to this MCP resource, because a
/// token that a listed client got for another resource passes too. Enforce
/// resource-specific scopes separately.
#[derive(Clone, Debug)]
pub struct ClerkOAuthVerifier {
    inner: OidcVerifier,
}

impl ClerkOAuthVerifier {
    /// Uses the Clerk instance's Frontend API URL and signing keys.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an empty `client_ids` list, a
    /// blank entry in it or an invalid issuer URL, and
    /// [`ProviderVerifierError::Verification`] when the egress client for the JWKS endpoint
    /// cannot be built.
    pub fn new<I, T>(issuer: impl AsRef<str>, client_ids: I) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = OidcConfig::client_bound(issuer, client_ids)?;
        let jwks_uri = clerk_jwks_uri(&config)?;
        Self::from_config(config, jwks_uri)
    }

    /// Uses an explicit signing-key endpoint with the same OAuth client binding.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an empty `client_ids` list, a
    /// blank entry in it or an invalid issuer URL, and
    /// [`ProviderVerifierError::Verification`] when `jwks_uri` does not parse or the egress
    /// client cannot be built.
    pub fn from_jwks_uri<I, T>(
        issuer: impl AsRef<str>,
        client_ids: I,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        Self::from_config(OidcConfig::client_bound(issuer, client_ids)?, jwks_uri)
    }

    fn from_config(
        config: OidcConfig,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError> {
        let config = config
            .allowing_unchecked_audience()
            .with_clock_skew(std::time::Duration::ZERO);
        Ok(Self {
            inner: OidcVerifier::from_jwks_uri(config, jwks_uri)?,
        })
    }
}

impl IdentityVerifier for ClerkOAuthVerifier {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        self.inner.verify(token)
    }
}

/// Clerk OAuth JWT verification for dynamically registered MCP clients.
///
/// Dynamic client registration gives every MCP client its own `client_id`, so
/// this verifier requires a non-empty `client_id` without pinning it, which
/// also rejects Clerk session tokens. Clerk does not document how an OAuth
/// access token is bound to a resource, so every token must grant all of the
/// configured product-prefixed scopes instead.
#[derive(Clone, Debug)]
pub struct ClerkMcpVerifier {
    inner: OidcVerifier,
}

impl ClerkMcpVerifier {
    /// Uses the Clerk instance's Frontend API URL as issuer and JWKS host.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an invalid issuer URL or
    /// an empty or blank-entry `required_scopes`, and
    /// [`ProviderVerifierError::Verification`] when the egress client cannot be built.
    pub fn new<I, T>(
        issuer: impl AsRef<str>,
        required_scopes: I,
    ) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = OidcConfig::scope_bound(issuer, required_scopes)?;
        let jwks_uri = clerk_jwks_uri(&config)?;
        Ok(Self {
            inner: OidcVerifier::from_jwks_uri(config, jwks_uri.as_str())?,
        })
    }

    /// Uses an explicit signing-key endpoint with the same scope binding.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an invalid issuer URL or
    /// an empty or blank-entry `required_scopes`, and
    /// [`ProviderVerifierError::Verification`] when `jwks_uri` does not parse or the
    /// egress client cannot be built.
    pub fn from_jwks_uri<I, T>(
        issuer: impl AsRef<str>,
        required_scopes: I,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = OidcConfig::scope_bound(issuer, required_scopes)?;
        Ok(Self {
            inner: OidcVerifier::from_jwks_uri(config, jwks_uri)?,
        })
    }
}

impl IdentityVerifier for ClerkMcpVerifier {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        self.inner.verify(token)
    }
}

/// WorkOS AuthKit session-token verification bound to one application client.
///
/// AuthKit session tokens carry no `aud` claim by default. A token with one, from a
/// WorkOS JWT template, is refused unless [`WorkOsVerifier::with_audiences`] names
/// one of its audiences. This adapter requires the token's `client_id` claim to
/// match the configured application and maps `org_id` into
/// [`Principal::organization`].
#[derive(Clone, Debug)]
pub struct WorkOsVerifier {
    inner: OidcVerifier,
}

impl WorkOsVerifier {
    /// Uses WorkOS's default issuer and client-specific signing-key endpoint.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::with_issuer`] with the default WorkOS issuer.
    pub fn new(client_id: impl Into<String>) -> Result<Self, ProviderVerifierError> {
        Self::with_issuer(WORKOS_ISSUER, client_id)
    }

    /// Uses a custom AuthKit issuer and WorkOS's client-specific signing-key endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an empty `client_id` or an
    /// invalid issuer URL, and [`ProviderVerifierError::Verification`] when the egress
    /// client for the JWKS endpoint cannot be built.
    pub fn with_issuer(
        issuer: impl AsRef<str>,
        client_id: impl Into<String>,
    ) -> Result<Self, ProviderVerifierError> {
        let client_id = client_id.into();
        let jwks_uri = workos_jwks_uri(&client_id)?;
        Self::from_jwks_uri(issuer, client_id, jwks_uri.as_str())
    }

    /// Uses explicit issuer and JWKS endpoints while retaining WorkOS claim validation.
    ///
    /// This supports WorkOS Emulate, a private proxy, and integration tests.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] for an empty `client_id` or an
    /// invalid issuer URL, and [`ProviderVerifierError::Verification`] when
    /// `jwks_uri` does not parse or the egress client cannot be built.
    pub fn from_jwks_uri(
        issuer: impl AsRef<str>,
        client_id: impl Into<String>,
        jwks_uri: impl AsRef<str>,
    ) -> Result<Self, ProviderVerifierError> {
        let config = OidcConfig::client_bound(issuer, [client_id])?.with_session_id_sessions();
        Ok(Self {
            inner: OidcVerifier::from_jwks_uri(config, jwks_uri)?,
        })
    }

    /// Requires the token's `aud` claim to contain one of `audiences`. Without this call a
    /// token with an `aud` claim is refused.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderVerifierError::Configuration`] when `audiences` is empty or
    /// contains an empty string.
    pub fn with_audiences<I, T>(self, audiences: I) -> Result<Self, ProviderVerifierError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = self.inner.config().clone().with_audiences(audiences)?;
        Ok(Self {
            inner: self.inner.with_config(config),
        })
    }

    /// Copies the named top-level string or boolean claims into [`Principal::profile_claims`].
    #[must_use]
    pub fn with_profile_claims<I, T>(self, claims: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let config = self.inner.config().clone().with_profile_claims(claims);
        Self {
            inner: self.inner.with_config(config),
        }
    }

    /// Returns the AuthKit issuer this verifier accepts.
    #[must_use]
    pub fn issuer(&self) -> &str {
        self.inner.issuer()
    }

    /// Verifies one WorkOS AuthKit session token.
    ///
    /// # Errors
    ///
    /// Fails like [`OidcVerifier::verify`].
    pub async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        self.inner.verify(token).await
    }

    pub(crate) fn into_oidc(self) -> OidcVerifier {
        self.inner
    }
}

impl IdentityVerifier for WorkOsVerifier {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        WorkOsVerifier::verify(self, token)
    }
}

fn clerk_jwks_uri(config: &OidcConfig) -> Result<Url, OidcConfigError> {
    let mut jwks_uri = config.issuer_url.clone();
    let mut segments = jwks_uri
        .path_segments_mut()
        .map_err(|_| OidcConfigError::IssuerCannotBeBase)?;
    segments
        .pop_if_empty()
        .push(".well-known")
        .push("jwks.json");
    drop(segments);
    Ok(jwks_uri)
}

fn workos_jwks_uri(client_id: &str) -> Result<Url, OidcConfigError> {
    if client_id.is_empty() {
        return Err(OidcConfigError::EmptyValue("client ID"));
    }
    let mut jwks_uri = Url::parse(WORKOS_JWKS_BASE)
        .map_err(|error| OidcConfigError::InvalidIssuer(error.to_string()))?;
    jwks_uri
        .path_segments_mut()
        .map_err(|_| OidcConfigError::IssuerCannotBeBase)?
        .pop_if_empty()
        .push(client_id);
    Ok(jwks_uri)
}

/// Invalid configuration for a Clerk or WorkOS verifier adapter.
#[derive(Debug, Error)]
pub enum ProviderVerifierError {
    /// The provider issuer, client, or allowlist was invalid.
    #[error(transparent)]
    Configuration(#[from] OidcConfigError),
    /// The provider's JWKS-backed verifier could not be constructed.
    #[error(transparent)]
    Verification(#[from] VerificationError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_urls_follow_documented_endpoints() -> Result<(), ProviderVerifierError> {
        let clerk_config = OidcConfig::clerk(
            "https://example.clerk.accounts.dev/",
            ["https://app.example.com"],
        )?;
        assert_eq!(
            clerk_jwks_uri(&clerk_config)?.as_str(),
            "https://example.clerk.accounts.dev/.well-known/jwks.json"
        );
        assert_eq!(
            workos_jwks_uri("client with spaces")?.as_str(),
            "https://api.workos.com/sso/jwks/client%20with%20spaces"
        );
        Ok(())
    }

    #[test]
    fn security_identifiers_cannot_be_empty() {
        assert!(matches!(
            ClerkVerifier::new("https://example.clerk.accounts.dev", Vec::<String>::new()),
            Err(ProviderVerifierError::Configuration(
                OidcConfigError::EmptyValue("authorized party")
            ))
        ));
        assert!(matches!(
            WorkOsVerifier::new(""),
            Err(ProviderVerifierError::Configuration(
                OidcConfigError::EmptyValue("client ID")
            ))
        ));
    }
}
