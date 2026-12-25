use std::{borrow::Cow, collections::BTreeSet, time::Duration};

use baukit_egress::AddressPolicy;
use reqwest::Url;
use thiserror::Error;

#[derive(Clone, Debug)]
pub(crate) enum TokenProfile {
    Oidc,
    Clerk {
        authorized_parties: BTreeSet<String>,
        allow_missing_azp: bool,
    },
    ClientBound {
        client_ids: BTreeSet<String>,
        allow_unchecked_audience: bool,
    },
    ScopeBound {
        required_scopes: BTreeSet<String>,
    },
}

/// Which verified access tokens are the user's own session. Every other token is an agent's.
#[derive(Clone, Debug)]
pub(crate) enum SessionRule {
    /// The provider issues no session tokens to this verifier.
    Never,
    /// The token was issued to one of these clients.
    FirstPartyClients(BTreeSet<String>),
    /// The token names a provider session in `sid`, which OAuth and machine tokens do not have.
    SessionId,
}

impl TokenProfile {
    /// Whether a token with an `aud` claim fails when no audience is configured, as RFC 7519
    /// section 4.1.3 requires of a recipient that the claim does not name.
    pub(crate) fn refuses_audience(&self) -> bool {
        match self {
            Self::Oidc | Self::Clerk { .. } => true,
            Self::ClientBound {
                allow_unchecked_audience,
                ..
            } => !*allow_unchecked_audience,
            Self::ScopeBound { .. } => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClaimPath(Vec<String>);

impl ClaimPath {
    fn top_level(claim: impl Into<String>) -> Self {
        Self(vec![claim.into()])
    }

    fn nested(claim: impl Into<String>, member: impl Into<String>) -> Self {
        Self(vec![claim.into(), member.into()])
    }

    pub(crate) fn segments(&self) -> &[String] {
        &self.0
    }
}

/// JWT signing algorithms that can be explicitly allowed by a verifier.
///
/// Symmetric algorithms are intentionally unsupported because OIDC verification
/// should not distribute a provider's signing secret through JWKS.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SigningAlgorithm {
    /// RSASSA-PKCS1-v1_5 using SHA-256.
    Rs256,
    /// RSASSA-PKCS1-v1_5 using SHA-384.
    Rs384,
    /// RSASSA-PKCS1-v1_5 using SHA-512.
    Rs512,
    /// RSASSA-PSS using SHA-256.
    Ps256,
    /// RSASSA-PSS using SHA-384.
    Ps384,
    /// RSASSA-PSS using SHA-512.
    Ps512,
    /// ECDSA P-256 using SHA-256.
    Es256,
    /// ECDSA P-384 using SHA-384.
    Es384,
    /// Ed25519.
    EdDsa,
}

impl SigningAlgorithm {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Ps256 => "PS256",
            Self::Ps384 => "PS384",
            Self::Ps512 => "PS512",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::EdDsa => "EdDSA",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "RS256" => Some(Self::Rs256),
            "RS384" => Some(Self::Rs384),
            "RS512" => Some(Self::Rs512),
            "PS256" => Some(Self::Ps256),
            "PS384" => Some(Self::Ps384),
            "PS512" => Some(Self::Ps512),
            "ES256" => Some(Self::Es256),
            "ES384" => Some(Self::Es384),
            "EdDSA" => Some(Self::EdDsa),
            _ => None,
        }
    }
}

const DEFAULT_SCOPE_CLAIM: &str = "scope";
const DEFAULT_AUTHENTICATED_AT_CLAIM: &str = "auth_time";

/// Custom Clerk session-token claim that carries the session's sign-in time.
///
/// Clerk session tokens have no `auth_time`. Add this claim to the instance's
/// session token as `"{{session.created_at}}"`, Unix seconds, and
/// [`ClerkVerifier`](crate::ClerkVerifier) maps it to
/// [`Principal::authenticated_at`](crate::Principal::authenticated_at).
/// Without it the verifier falls back to `auth_time`, which Clerk does not
/// send, so the principal has no authentication time.
pub const CLERK_SIGN_IN_TIME_CLAIM: &str = "session_created_at";

/// Configuration that maps provider claims onto Baukit's stable principal fields.
///
/// The RFC 9068 `scope` claim is mapped into [`Principal::scopes`](crate::Principal::scopes)
/// by default. Every other claim stays private until configured here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrincipalClaimMapping {
    pub(crate) organization: Option<ClaimPath>,
    pub(crate) tenant: Option<ClaimPath>,
    pub(crate) client_id: Option<ClaimPath>,
    pub(crate) scope: Cow<'static, str>,
    pub(crate) authenticated_at: Cow<'static, str>,
    pub(crate) profile: BTreeSet<String>,
}

impl Default for PrincipalClaimMapping {
    fn default() -> Self {
        Self::new()
    }
}

impl PrincipalClaimMapping {
    /// Creates a mapping with the standard `sub` identity and `scope` claims.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            organization: None,
            tenant: None,
            client_id: None,
            scope: Cow::Borrowed(DEFAULT_SCOPE_CLAIM),
            authenticated_at: Cow::Borrowed(DEFAULT_AUTHENTICATED_AT_CLAIM),
            profile: BTreeSet::new(),
        }
    }

    /// Maps a top-level provider claim into [`Principal::organization`](crate::Principal::organization).
    #[must_use]
    pub fn organization_claim(mut self, claim: impl Into<String>) -> Self {
        self.organization = Some(ClaimPath::top_level(claim));
        self
    }

    /// Maps a top-level provider claim into [`Principal::tenant`](crate::Principal::tenant).
    #[must_use]
    pub fn tenant_claim(mut self, claim: impl Into<String>) -> Self {
        self.tenant = Some(ClaimPath::top_level(claim));
        self
    }

    /// Maps a verified top-level provider claim into [`Principal::client_id`](crate::Principal::client_id).
    ///
    /// For example, Keycloak uses `azp`. No client claim is mapped by default.
    #[must_use]
    pub fn client_id_claim(mut self, claim: impl Into<String>) -> Self {
        self.client_id = Some(ClaimPath::top_level(claim));
        self
    }

    /// Reads [`Principal::scopes`](crate::Principal::scopes) from another top-level claim.
    ///
    /// RFC 9068 access tokens carry `scope` as a space-delimited string. Some
    /// providers emit an array of strings under another name, such as `scp`.
    /// Both shapes are accepted.
    #[must_use]
    pub fn scope_claim(mut self, claim: impl Into<String>) -> Self {
        self.scope = Cow::Owned(claim.into());
        self
    }

    /// Adds verified top-level claims to [`Principal::profile_claims`](crate::Principal::profile_claims).
    ///
    /// Only string and boolean values are copied, for example `email`,
    /// `email_verified`, `name`, and `picture`. Unselected claims stay private.
    /// `auth_time`, or [`CLERK_SIGN_IN_TIME_CLAIM`] for Clerk, is reserved for
    /// [`Principal::authenticated_at`](crate::Principal::authenticated_at).
    #[must_use]
    pub fn profile_claims<I, T>(mut self, claims: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.profile.extend(claims.into_iter().map(Into::into));
        self
    }

    pub(crate) fn clerk() -> Self {
        Self {
            organization: Some(ClaimPath::nested("o", "id")),
            authenticated_at: Cow::Borrowed(CLERK_SIGN_IN_TIME_CLAIM),
            ..Self::new()
        }
    }

    pub(crate) fn client_bound() -> Self {
        Self {
            organization: Some(ClaimPath::top_level("org_id")),
            client_id: Some(ClaimPath::top_level("client_id")),
            ..Self::new()
        }
    }
}

const DEFAULT_JWKS_FRESH_FOR: Duration = Duration::from_secs(300);
pub(crate) const DEFAULT_STARTUP_BUDGET: Duration = Duration::from_secs(60);

/// Provider-neutral OIDC verification configuration.
#[derive(Clone, Debug)]
pub struct OidcConfig {
    pub(crate) issuer: String,
    pub(crate) issuer_url: Url,
    pub(crate) audiences: BTreeSet<String>,
    pub(crate) client_id: Option<String>,
    pub(crate) allowed_clients: Option<BTreeSet<String>>,
    pub(crate) algorithms: BTreeSet<SigningAlgorithm>,
    pub(crate) cache_ttl: Duration,
    pub(crate) jwks_uri: Option<Url>,
    pub(crate) startup_budget: Duration,
    pub(crate) jwks_refresh_cooldown: Duration,
    pub(crate) jwks_stale_grace: Duration,
    pub(crate) require_access_token_type: bool,
    pub(crate) request_timeout: Duration,
    pub(crate) clock_skew: Duration,
    pub(crate) claim_mapping: PrincipalClaimMapping,
    pub(crate) token_profile: TokenProfile,
    pub(crate) session_rule: SessionRule,
    pub(crate) egress_policy: Option<AddressPolicy>,
}

const DEFAULT_JWKS_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const DEFAULT_JWKS_STALE_GRACE: Duration = Duration::from_secs(3600);

impl OidcConfig {
    /// Creates configuration for an issuer and one required audience.
    ///
    /// Access tokens have no client allowlist by default. ID-token verification
    /// requires an explicit client ID through [`Self::with_client_id`].
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] for an empty issuer or audience,
    /// [`OidcConfigError::InvalidIssuer`] when the issuer is not an absolute URL, and
    /// [`OidcConfigError::IssuerCannotBeBase`] when it cannot carry a path.
    pub fn new(
        issuer: impl AsRef<str>,
        audience: impl Into<String>,
    ) -> Result<Self, OidcConfigError> {
        let issuer_url = parsed_issuer(issuer.as_ref())?;
        let audience = audience.into();
        validate_nonempty("audience", &audience)?;
        Ok(Self {
            issuer: issuer.as_ref().to_owned(),
            issuer_url,
            client_id: None,
            allowed_clients: None,
            audiences: BTreeSet::from([audience]),
            algorithms: BTreeSet::from([SigningAlgorithm::Rs256]),
            cache_ttl: DEFAULT_JWKS_FRESH_FOR,
            jwks_uri: None,
            startup_budget: DEFAULT_STARTUP_BUDGET,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            jwks_stale_grace: DEFAULT_JWKS_STALE_GRACE,
            require_access_token_type: false,
            request_timeout: Duration::from_secs(5),
            clock_skew: Duration::from_secs(60),
            claim_mapping: PrincipalClaimMapping::new(),
            token_profile: TokenProfile::Oidc,
            session_rule: SessionRule::Never,
            egress_policy: None,
        })
    }

    pub(crate) fn clerk<I, T>(
        issuer: impl AsRef<str>,
        authorized_parties: I,
    ) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let authorized_parties = nonempty_values("authorized party", authorized_parties)?;
        Ok(Self {
            issuer: issuer.as_ref().to_owned(),
            issuer_url: parsed_issuer(issuer.as_ref())?,
            audiences: BTreeSet::new(),
            client_id: None,
            allowed_clients: None,
            algorithms: BTreeSet::from([SigningAlgorithm::Rs256]),
            cache_ttl: DEFAULT_JWKS_FRESH_FOR,
            jwks_uri: None,
            startup_budget: DEFAULT_STARTUP_BUDGET,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            jwks_stale_grace: DEFAULT_JWKS_STALE_GRACE,
            require_access_token_type: false,
            request_timeout: Duration::from_secs(5),
            clock_skew: Duration::from_secs(5),
            claim_mapping: PrincipalClaimMapping::clerk(),
            session_rule: SessionRule::SessionId,
            token_profile: TokenProfile::Clerk {
                authorized_parties,
                allow_missing_azp: false,
            },
            egress_policy: None,
        })
    }

    pub(crate) fn allowing_missing_authorized_party(mut self) -> Self {
        if let TokenProfile::Clerk {
            allow_missing_azp, ..
        } = &mut self.token_profile
        {
            *allow_missing_azp = true;
        }
        self
    }

    pub(crate) fn client_bound<I, T>(
        issuer: impl AsRef<str>,
        client_ids: I,
    ) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let client_ids = nonempty_values("client ID", client_ids)?;
        Ok(Self {
            issuer: issuer.as_ref().to_owned(),
            issuer_url: parsed_issuer(issuer.as_ref())?,
            audiences: BTreeSet::new(),
            client_id: None,
            allowed_clients: None,
            algorithms: BTreeSet::from([SigningAlgorithm::Rs256]),
            cache_ttl: DEFAULT_JWKS_FRESH_FOR,
            jwks_uri: None,
            startup_budget: DEFAULT_STARTUP_BUDGET,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            jwks_stale_grace: DEFAULT_JWKS_STALE_GRACE,
            require_access_token_type: false,
            request_timeout: Duration::from_secs(5),
            clock_skew: Duration::from_secs(60),
            claim_mapping: PrincipalClaimMapping::client_bound(),
            session_rule: SessionRule::Never,
            token_profile: TokenProfile::ClientBound {
                client_ids,
                allow_unchecked_audience: false,
            },
            egress_policy: None,
        })
    }

    pub(crate) fn with_session_id_sessions(mut self) -> Self {
        self.session_rule = SessionRule::SessionId;
        self
    }

    pub(crate) fn allowing_unchecked_audience(mut self) -> Self {
        if let TokenProfile::ClientBound {
            allow_unchecked_audience,
            ..
        } = &mut self.token_profile
        {
            *allow_unchecked_audience = true;
        }
        self
    }

    pub(crate) fn scope_bound<I, T>(
        issuer: impl AsRef<str>,
        required_scopes: I,
    ) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let required_scopes = nonempty_values("required scope", required_scopes)?;
        Ok(Self {
            issuer: issuer.as_ref().to_owned(),
            issuer_url: parsed_issuer(issuer.as_ref())?,
            audiences: BTreeSet::new(),
            client_id: None,
            allowed_clients: None,
            algorithms: BTreeSet::from([SigningAlgorithm::Rs256]),
            cache_ttl: DEFAULT_JWKS_FRESH_FOR,
            jwks_uri: None,
            startup_budget: DEFAULT_STARTUP_BUDGET,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            jwks_stale_grace: DEFAULT_JWKS_STALE_GRACE,
            require_access_token_type: false,
            request_timeout: Duration::from_secs(5),
            clock_skew: Duration::ZERO,
            claim_mapping: PrincipalClaimMapping::client_bound(),
            session_rule: SessionRule::Never,
            token_profile: TokenProfile::ScopeBound { required_scopes },
            egress_policy: None,
        })
    }

    /// Creates Keycloak-shaped configuration using `/realms/{realm}` as the issuer.
    ///
    /// This is only a URL convention. Discovery and verification still use
    /// standard OIDC metadata and no Keycloak SDK or API.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] for an empty realm or audience,
    /// [`OidcConfigError::InvalidIssuer`] when `base_url` does not parse, and
    /// [`OidcConfigError::IssuerCannotBeBase`] when it cannot carry a path.
    pub fn keycloak(
        base_url: impl AsRef<str>,
        realm: impl AsRef<str>,
        audience: impl Into<String>,
    ) -> Result<Self, OidcConfigError> {
        let realm = realm.as_ref();
        validate_nonempty("realm", realm)?;
        let mut issuer = Url::parse(base_url.as_ref())
            .map_err(|error| OidcConfigError::InvalidIssuer(error.to_string()))?;
        issuer.set_query(None);
        issuer.set_fragment(None);
        {
            let mut segments = issuer
                .path_segments_mut()
                .map_err(|_| OidcConfigError::IssuerCannotBeBase)?;
            segments.pop_if_empty().push("realms").push(realm);
        }
        Self::new(issuer.as_str(), audience)
    }

    /// Replaces the acceptable audiences. At least one non-empty value is required.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] when `audiences` is empty or contains
    /// an empty string.
    pub fn with_audiences<I, T>(mut self, audiences: I) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.audiences = audiences.into_iter().map(Into::into).collect();
        if self.audiences.is_empty() || self.audiences.iter().any(String::is_empty) {
            return Err(OidcConfigError::EmptyValue("audience"));
        }
        Ok(self)
    }

    /// Sets the OAuth client ID required for ID-token verification.
    ///
    /// ID tokens must include this client in `aud`. Several audiences require
    /// this exact client in `azp`, as does any present `azp` on an ID token.
    /// This does not restrict the clients allowed to send access tokens.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] when `client_id` is empty.
    pub fn with_client_id(mut self, client_id: impl Into<String>) -> Result<Self, OidcConfigError> {
        let client_id = client_id.into();
        validate_nonempty("client ID", &client_id)?;
        self.client_id = Some(client_id);
        Ok(self)
    }

    /// Requires access tokens to carry `azp` from this allowlist.
    ///
    /// At least one non-empty client ID is required. ID-token verification uses
    /// [`Self::with_client_id`] independently of this list.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] when `clients` is empty or contains
    /// an empty string.
    pub fn with_allowed_clients<I, T>(mut self, clients: I) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.allowed_clients = Some(nonempty_values("client ID", clients)?);
        Ok(self)
    }

    /// Names the product's own apps, whose access tokens are the user's session.
    ///
    /// A token whose `azp` is one of these client IDs keeps the full rights of the user. Every other
    /// token counts as an agent with only its scopes. Without this call every token is an agent's.
    /// List the web app, the mobile app and the client of the browser session, and never a client
    /// that a third party or an AI assistant uses. The list rejects no token:
    /// [`Self::with_allowed_clients`] does that, and may name agents too.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyValue`] when `clients` is empty or contains
    /// an empty string.
    pub fn with_first_party_clients<I, T>(mut self, clients: I) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.session_rule = SessionRule::FirstPartyClients(nonempty_values("client ID", clients)?);
        Ok(self)
    }

    /// Replaces the signing-algorithm allowlist. At least one algorithm is required.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::EmptyAlgorithmAllowlist`] when `algorithms` is empty.
    pub fn with_allowed_algorithms<I>(mut self, algorithms: I) -> Result<Self, OidcConfigError>
    where
        I: IntoIterator<Item = SigningAlgorithm>,
    {
        self.algorithms = algorithms.into_iter().collect();
        if self.algorithms.is_empty() {
            return Err(OidcConfigError::EmptyAlgorithmAllowlist);
        }
        Ok(self)
    }

    /// Sets how long a successfully fetched JWKS remains fresh.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::ZeroDuration`] when `cache_ttl` is zero.
    pub fn with_jwks_cache_ttl(mut self, cache_ttl: Duration) -> Result<Self, OidcConfigError> {
        validate_duration("JWKS cache TTL", cache_ttl)?;
        self.cache_ttl = cache_ttl;
        Ok(self)
    }

    /// Sets how long after the fresh TTL a cached JWKS still verifies known key
    /// ids while refreshing fails. Defaults to one hour. Unknown key ids never
    /// use a stale set.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::ZeroDuration`] when `stale_for` is zero.
    pub fn with_jwks_stale_window(mut self, stale_for: Duration) -> Result<Self, OidcConfigError> {
        validate_duration("JWKS stale window", stale_for)?;
        self.jwks_stale_grace = stale_for;
        Ok(self)
    }

    /// Sets a static JWKS URL, so [`OidcVerifier::discover`](crate::OidcVerifier::discover)
    /// skips discovery and startup does not depend on the issuer being up.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::InvalidJwksUri`] when `jwks_uri` is not an
    /// absolute `http` or `https` URL.
    pub fn with_jwks_uri(mut self, jwks_uri: impl AsRef<str>) -> Result<Self, OidcConfigError> {
        let url = Url::parse(jwks_uri.as_ref())
            .map_err(|error| OidcConfigError::InvalidJwksUri(error.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err(OidcConfigError::InvalidJwksUri(
                "scheme must be http or https with a host".to_owned(),
            ));
        }
        self.jwks_uri = Some(url);
        Ok(self)
    }

    /// Sets how long [`OidcVerifier::discover`](crate::OidcVerifier::discover)
    /// retries an unreachable issuer before startup fails. Defaults to 60 seconds.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::ZeroDuration`] when `budget` is zero.
    pub fn with_startup_budget(mut self, budget: Duration) -> Result<Self, OidcConfigError> {
        validate_duration("startup budget", budget)?;
        self.startup_budget = budget;
        Ok(self)
    }

    /// Sets the minimum time between JWKS refetches caused by an unknown `kid`.
    ///
    /// The cooldown is global and counts from the end of the last fetch, so a
    /// stream of random key IDs costs at most one fetch per cooldown. Defaults to 30 seconds.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::ZeroDuration`] when `cooldown` is zero.
    pub fn with_jwks_refresh_cooldown(
        mut self,
        cooldown: Duration,
    ) -> Result<Self, OidcConfigError> {
        validate_duration("JWKS refresh cooldown", cooldown)?;
        self.jwks_refresh_cooldown = cooldown;
        Ok(self)
    }

    /// Sets how long past the cache TTL known keys stay usable while refreshes fail.
    ///
    /// Defaults to one hour. Zero disables stale serving.
    #[must_use]
    pub const fn with_jwks_stale_grace(mut self, grace: Duration) -> Self {
        self.jwks_stale_grace = grace;
        self
    }

    /// Requires the RFC 9068 `typ: at+jwt` header on access tokens.
    ///
    /// Off by default because many providers still issue `typ: JWT`.
    #[must_use]
    pub const fn requiring_access_token_type(mut self) -> Self {
        self.require_access_token_type = true;
        self
    }

    /// Sets the timeout applied independently to discovery and JWKS requests.
    ///
    /// # Errors
    ///
    /// Returns [`OidcConfigError::ZeroDuration`] when `request_timeout` is zero.
    pub fn with_request_timeout(
        mut self,
        request_timeout: Duration,
    ) -> Result<Self, OidcConfigError> {
        validate_duration("request timeout", request_timeout)?;
        self.request_timeout = request_timeout;
        Ok(self)
    }

    /// Overrides the egress address policy for discovery and JWKS requests.
    ///
    /// By default the verifier reaches only the exact scheme, host and port of
    /// the issuer, or of the explicit JWKS URL, and of the JWKS URL that discovery
    /// names.
    #[must_use]
    pub fn with_egress_policy(mut self, policy: AddressPolicy) -> Self {
        self.egress_policy = Some(policy);
        self
    }

    /// Sets allowed clock skew for `exp` and `nbf` checks.
    #[must_use]
    pub const fn with_clock_skew(mut self, clock_skew: Duration) -> Self {
        self.clock_skew = clock_skew;
        self
    }

    /// Configures optional organization, tenant, OAuth client, scope, and profile claim mappings.
    #[must_use]
    pub fn with_principal_claims(mut self, mapping: PrincipalClaimMapping) -> Self {
        self.claim_mapping = mapping;
        self
    }

    pub(crate) fn with_profile_claims<I, T>(mut self, claims: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.claim_mapping = self.claim_mapping.profile_claims(claims);
        self
    }

    /// Returns the exact issuer expected in discovery metadata and tokens.
    #[must_use]
    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    pub(crate) fn discovery_url(&self) -> Url {
        let mut discovery = self.issuer_url.clone();
        discovery.set_path(&format!(
            "{}/.well-known/openid-configuration",
            self.issuer_url.path().trim_end_matches('/')
        ));
        discovery
    }
}

fn parsed_issuer(value: &str) -> Result<Url, OidcConfigError> {
    validate_nonempty("issuer", value)?;
    let mut issuer =
        Url::parse(value).map_err(|error| OidcConfigError::InvalidIssuer(error.to_string()))?;
    if issuer.cannot_be_a_base() {
        return Err(OidcConfigError::IssuerCannotBeBase);
    }
    issuer.set_query(None);
    issuer.set_fragment(None);
    Ok(issuer)
}

fn validate_nonempty(name: &'static str, value: &str) -> Result<(), OidcConfigError> {
    if value.is_empty() {
        Err(OidcConfigError::EmptyValue(name))
    } else {
        Ok(())
    }
}

fn nonempty_values<I, T>(name: &'static str, values: I) -> Result<BTreeSet<String>, OidcConfigError>
where
    I: IntoIterator<Item = T>,
    T: Into<String>,
{
    let values = values.into_iter().map(Into::into).collect::<BTreeSet<_>>();
    if values.is_empty() || values.iter().any(|value| value.trim().is_empty()) {
        Err(OidcConfigError::EmptyValue(name))
    } else {
        Ok(values)
    }
}

fn validate_duration(name: &'static str, duration: Duration) -> Result<(), OidcConfigError> {
    if duration.is_zero() {
        Err(OidcConfigError::ZeroDuration(name))
    } else {
        Ok(())
    }
}

/// Invalid OIDC verifier configuration.
#[derive(Debug, Error)]
pub enum OidcConfigError {
    /// A required string is empty.
    #[error("{0} must not be empty")]
    EmptyValue(&'static str),
    /// The issuer is not an absolute URL.
    #[error("issuer must be a valid absolute URL: {0}")]
    InvalidIssuer(String),
    /// The issuer URL cannot be used as a hierarchical base URL.
    #[error("issuer URL cannot be used as a base URL")]
    IssuerCannotBeBase,
    /// No signing algorithms were allowed.
    #[error("signing-algorithm allowlist must not be empty")]
    EmptyAlgorithmAllowlist,
    /// The static JWKS URL is not an absolute `http` or `https` URL.
    #[error("JWKS URI is invalid: {0}")]
    InvalidJwksUri(String),
    /// A network or cache duration is zero.
    #[error("{0} must be greater than zero")]
    ZeroDuration(&'static str),
}

/// Profile constructors for the fuzz targets. Not a public API.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
impl OidcConfig {
    pub fn fuzz_clerk(
        issuer: &str,
        authorized_parties: &[&str],
        allow_missing_azp: bool,
    ) -> Result<Self, OidcConfigError> {
        let config = Self::clerk(issuer, authorized_parties.iter().copied())?;
        Ok(if allow_missing_azp {
            config.allowing_missing_authorized_party()
        } else {
            config
        })
    }

    pub fn fuzz_client_bound(issuer: &str, client_ids: &[&str]) -> Result<Self, OidcConfigError> {
        Self::client_bound(issuer, client_ids.iter().copied())
    }

    pub fn fuzz_clerk_oauth(issuer: &str, client_ids: &[&str]) -> Result<Self, OidcConfigError> {
        Ok(Self::client_bound(issuer, client_ids.iter().copied())?.allowing_unchecked_audience())
    }

    pub fn fuzz_scope_bound(issuer: &str, scopes: &[&str]) -> Result<Self, OidcConfigError> {
        Self::scope_bound(issuer, scopes.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycloak_defaults_build_realm_discovery_url() -> Result<(), OidcConfigError> {
        let config = OidcConfig::keycloak("https://identity.example.com/base/", "my realm", "api")?;
        assert_eq!(
            config.issuer(),
            "https://identity.example.com/base/realms/my%20realm"
        );
        assert_eq!(
            config.discovery_url().as_str(),
            "https://identity.example.com/base/realms/my%20realm/.well-known/openid-configuration"
        );
        Ok(())
    }

    #[test]
    fn empty_allowlists_and_zero_timeouts_are_rejected() -> Result<(), OidcConfigError> {
        let config = OidcConfig::new("https://identity.example.com/realms/test", "api")?;
        assert!(matches!(
            config.clone().with_allowed_algorithms([]),
            Err(OidcConfigError::EmptyAlgorithmAllowlist)
        ));
        assert!(matches!(
            config.with_request_timeout(Duration::ZERO),
            Err(OidcConfigError::ZeroDuration("request timeout"))
        ));
        Ok(())
    }

    #[test]
    fn static_jwks_uri_and_resilience_durations_are_validated() -> Result<(), OidcConfigError> {
        let config = OidcConfig::new("https://identity.example.com/realms/test", "api")?;
        for invalid in [
            "not a url",
            "ftp://identity.example.com/certs",
            "data:text/plain,x",
        ] {
            assert!(matches!(
                config.clone().with_jwks_uri(invalid),
                Err(OidcConfigError::InvalidJwksUri(_))
            ));
        }
        let configured = config
            .clone()
            .with_jwks_uri("http://keycloak.internal:8080/realms/test/certs")?;
        assert_eq!(
            configured.jwks_uri.as_ref().map(Url::as_str),
            Some("http://keycloak.internal:8080/realms/test/certs")
        );
        assert!(matches!(
            config.clone().with_startup_budget(Duration::ZERO),
            Err(OidcConfigError::ZeroDuration("startup budget"))
        ));
        assert!(matches!(
            config.clone().with_jwks_stale_window(Duration::ZERO),
            Err(OidcConfigError::ZeroDuration("JWKS stale window"))
        ));
        assert_eq!(config.startup_budget, Duration::from_secs(60));
        assert_eq!(config.jwks_stale_grace, Duration::from_secs(3600));
        Ok(())
    }
}
