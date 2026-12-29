use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;

use crate::ApiToken;

/// A verified, provider-neutral application identity.
///
/// The stable subject, verified login time, and explicitly configured context
/// cross the auth boundary. API-token principals also retain the verified stored
/// token metadata. Raw JWT claims are deliberately not exposed.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Principal {
    pub(super) subject: String,
    pub(super) issuer: Option<String>,
    pub(super) authenticated_at: Option<Timestamp>,
    pub(super) organization: Option<String>,
    pub(super) tenant: Option<String>,
    pub(super) client_id: Option<String>,
    pub(super) scopes: BTreeSet<String>,
    pub(super) profile_claims: BTreeMap<String, ProfileClaim>,
    pub(super) api_token: Option<ApiToken>,
    pub(super) api_token_is_stored: bool,
    pub(super) session: bool,
}

/// One verified profile claim selected with
/// [`PrincipalClaimMapping::profile_claims`](crate::PrincipalClaimMapping::profile_claims).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ProfileClaim {
    /// A string claim such as `email` or `name`.
    String(String),
    /// A boolean claim such as `email_verified`.
    Bool(bool),
}

impl ProfileClaim {
    /// Returns the value when the claim is a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            Self::Bool(_) => None,
        }
    }

    /// Returns the value when the claim is a boolean.
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::String(_) => None,
        }
    }
}

impl Principal {
    /// Creates an internal principal without organization, tenant, or OAuth client context.
    ///
    /// It counts as an agent without scopes until [`Self::with_session`] or [`Self::with_scopes`].
    /// To rename a verified principal, use [`Self::with_subject`], which keeps its credential.
    #[must_use]
    pub fn new(subject: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            issuer: None,
            authenticated_at: None,
            organization: None,
            tenant: None,
            client_id: None,
            scopes: BTreeSet::new(),
            profile_claims: BTreeMap::new(),
            api_token: None,
            api_token_is_stored: false,
            session: false,
        }
    }

    /// Builds the principal for a verified API token.
    ///
    /// [`ApiTokenVerifier`](crate::ApiTokenVerifier) passes the owner id as the
    /// subject. Products whose token owner is not the OIDC subject pass the
    /// subject they resolved for the owner, so authorization and erasure fences
    /// see the same subject as for an OIDC login.
    ///
    /// This constructor does not check revocation or expiry. The caller must
    /// verify the token against the current store on every request. Stored grants
    /// remain in [`Self::grants`]; [`Self::scopes`] stays empty for API tokens.
    #[must_use]
    pub fn from_api_token(subject: impl Into<String>, api_token: ApiToken) -> Self {
        Self {
            authenticated_at: Some(api_token.created_at),
            api_token: Some(api_token),
            ..Self::new(subject)
        }
    }

    /// Like [`from_api_token`](Self::from_api_token), for a token that has its row in the `api_tokens`
    /// table of this crate.
    ///
    /// [`ApiTokenVerifier`](crate::ApiTokenVerifier) uses it. Only such a token can ask the user first,
    /// because an approval reads the token from that table again.
    #[must_use]
    pub fn from_stored_api_token(subject: impl Into<String>, api_token: ApiToken) -> Self {
        Self {
            api_token_is_stored: true,
            ..Self::from_api_token(subject, api_token)
        }
    }

    pub(crate) const fn api_token_is_stored(&self) -> bool {
        self.api_token_is_stored
    }

    /// Changes the subject and keeps the session, the OAuth client, the scopes and the API token.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = subject.into();
        self
    }

    /// Adds organization context to a principal created by a trusted adapter.
    #[must_use]
    pub fn with_organization(mut self, organization: impl Into<String>) -> Self {
        self.organization = Some(organization.into());
        self
    }

    /// Marks the user's own session, which keeps the full rights of the user.
    ///
    /// Only an adapter that knows the credential came from one of the product's own apps calls this.
    /// It has no effect on an API token.
    #[must_use]
    pub fn with_session(mut self) -> Self {
        self.session = true;
        self
    }

    /// Replaces the scopes of a principal created by a trusted adapter.
    #[must_use]
    pub fn with_scopes<I, T>(mut self, scopes: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.scopes = scopes.into_iter().map(Into::into).collect();
        self
    }

    /// Names the OAuth client of a principal created by a trusted adapter, and the issuer of its token.
    #[must_use]
    pub fn with_client(mut self, issuer: impl Into<String>, client_id: impl Into<String>) -> Self {
        self.issuer = Some(issuer.into());
        self.client_id = Some(client_id.into());
        self
    }

    /// Returns whether the user's own session sent the request. An API token never is one.
    #[must_use]
    pub const fn is_session(&self) -> bool {
        self.session && self.api_token.is_none()
    }

    /// Adds the login time supplied by a trusted adapter.
    #[must_use]
    pub fn with_authenticated_at(mut self, authenticated_at: Timestamp) -> Self {
        self.authenticated_at = Some(authenticated_at);
        self
    }

    /// Returns the verified `auth_time`, which stays unchanged on token refresh.
    ///
    /// API tokens return their creation time. Absent claims and internal
    /// principals return `None`.
    #[must_use]
    pub const fn authenticated_at(&self) -> Option<Timestamp> {
        self.authenticated_at
    }

    /// Adds tenant context to a principal created by a trusted adapter.
    #[must_use]
    pub fn with_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into());
        self
    }

    /// Returns the provider's stable subject identifier.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Returns the verified OIDC issuer when the principal came from an OIDC token.
    ///
    /// Internal principals created with [`Principal::new`] have no issuer. OIDC
    /// identities should be keyed by the `(issuer, subject)` pair because `sub`
    /// is only unique within one issuer.
    #[must_use]
    pub fn issuer(&self) -> Option<&str> {
        self.issuer.as_deref()
    }

    /// Returns normalized organization context when configured and present.
    #[must_use]
    pub fn organization(&self) -> Option<&str> {
        self.organization.as_deref()
    }

    /// Returns normalized tenant context when configured and present.
    #[must_use]
    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// Returns the OAuth client identity from a configured, verified provider claim.
    ///
    /// Unconfigured or absent claims, API tokens, and internal principals return
    /// `None`. Products must apply their own client allowlist before granting
    /// client-restricted access. The client ID is not a user or tenant identity.
    #[must_use]
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// Returns the verified OAuth scopes of an OIDC principal.
    ///
    /// The set comes from the configured scope claim, `scope` by default. It is
    /// empty for API tokens, internal principals, and tokens without the claim.
    #[must_use]
    pub const fn scopes(&self) -> &BTreeSet<String> {
        &self.scopes
    }

    /// Returns the stored grants when an API token was verified.
    ///
    /// OIDC principals and internal principals return `None`, so a caller can
    /// tell "no grants" apart from "not an API token".
    #[must_use]
    pub fn grants(&self) -> Option<&BTreeSet<String>> {
        self.api_token.as_ref().map(|token| &token.grants)
    }

    /// Returns the verified profile claims selected by the verifier's configuration.
    #[must_use]
    pub const fn profile_claims(&self) -> &BTreeMap<String, ProfileClaim> {
        &self.profile_claims
    }

    /// Returns one selected profile claim when the token carried it.
    #[must_use]
    pub fn profile_claim(&self, name: &str) -> Option<&ProfileClaim> {
        self.profile_claims.get(name)
    }

    /// Returns the stored token metadata when an API token was verified.
    ///
    /// OIDC principals and internal principals created with [`Principal::new`]
    /// return `None`.
    #[must_use]
    pub const fn api_token(&self) -> Option<&ApiToken> {
        self.api_token.as_ref()
    }
}
