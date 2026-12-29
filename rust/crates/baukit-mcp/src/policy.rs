use std::{collections::BTreeSet, future::Future, sync::Arc, time::Duration};

pub use baukit_auth::Principal as VerifiedPrincipal;
use baukit_auth::{
    access::{Caller, Permission, Selection},
    client_grant::GrantRequired,
};

/// Identity and grants after a product's authentication policy has run.
/// Effective scopes start as the verified API token's grants or OIDC scopes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Principal {
    identity: VerifiedPrincipal,
    subject: String,
    scopes: BTreeSet<String>,
    caller: Option<Caller>,
    credential: Caller,
}

impl From<VerifiedPrincipal> for Principal {
    fn from(identity: VerifiedPrincipal) -> Self {
        Self {
            subject: identity.subject().to_owned(),
            scopes: identity
                .grants()
                .unwrap_or_else(|| identity.scopes())
                .clone(),
            credential: Caller::from_principal(&identity),
            identity,
            caller: None,
        }
    }
}

impl Principal {
    /// Creates an internal identity for service tests, without OAuth grants.
    pub fn new(subject: impl Into<String>) -> Self {
        VerifiedPrincipal::new(subject).into()
    }

    /// Maps the verified identity to a product account after a trusted lookup.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = subject.into();
        self
    }

    /// Restricts effective scopes to verified OIDC scopes or API-token grants.
    /// Policies cannot add scopes or restore scopes removed by an earlier call.
    #[must_use]
    pub fn with_scopes(mut self, scopes: impl IntoIterator<Item = String>) -> Self {
        self.scopes = scopes
            .into_iter()
            .filter(|scope| self.scopes.contains(scope))
            .collect();
        self.caller = self
            .caller
            .map(|caller| caller.with_token_permissions(self.scopes.iter().cloned()));
        self
    }

    /// Keeps `caller` and restricts the effective scopes to what it may use.
    /// The caller loses what a policy took away from the token, so a handler can rely on it for writes.
    /// [`ClientGrantPolicy`](crate::ClientGrantPolicy) calls it.
    #[must_use]
    pub fn with_caller(mut self, caller: Caller) -> Self {
        let caller = caller.with_token_permissions(self.scopes.iter().cloned());
        self.scopes.retain(|scope| caller.may_use(scope));
        self.caller = Some(caller);
        self
    }

    /// The caller remembers what the called tool needs, for a job that the tool starts.
    pub(crate) fn with_needed(mut self, needed: &[Permission]) -> Self {
        self.caller = self.caller.map(|caller| caller.with_needed(needed));
        self
    }

    /// The caller with its stored grant, for the check inside a write transaction and for activity
    /// entries. In a tool call, [`Caller::needed`] has the permissions of the tool. `None` when the
    /// policy read no grant.
    pub const fn caller(&self) -> Option<&Caller> {
        self.caller.as_ref()
    }

    /// The objects for which this caller may use `permission`. Pass it to the repository of a tool that
    /// [`selects`](crate::ScopedTool::selects).
    ///
    /// Without a policy that reads grants, it is what the API token of the request stores.
    #[must_use]
    pub fn selection(&self, permission: Permission) -> Selection<'_> {
        self.credential().selection(permission)
    }

    pub(crate) fn credential(&self) -> &Caller {
        self.caller.as_ref().unwrap_or(&self.credential)
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn issuer(&self) -> Option<&str> {
        self.identity.issuer()
    }

    pub fn client_id(&self) -> Option<&str> {
        self.identity.client_id()
    }

    pub fn scopes(&self) -> &BTreeSet<String> {
        &self.scopes
    }

    /// Original verified issuer, subject, client and claims for account policies.
    pub fn verified_identity(&self) -> &VerifiedPrincipal {
        &self.identity
    }
}

/// A safe denial. Provider and database details must stay inside the adapter.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PolicyDenial {
    #[error("inactive or revoked identity")]
    Inactive,
    #[error("required scopes are missing")]
    InsufficientScope(Vec<String>),
    /// The answer is `403 grant_required` without a challenge, because a new sign-in does not help.
    #[error("the user has to connect this client again")]
    GrantRequired(GrantRequired),
    #[error("authentication policy unavailable")]
    Unavailable,
    #[error("product quota exhausted")]
    RateLimited(Duration),
}

/// Runs for every authenticated HTTP request, after bearer-token verification.
/// Account lookups and erasure fences belong here, before tool discovery or execution.
/// The verifier must check API-token revocation and expiry on every request.
pub trait AuthenticationPolicy: Send + Sync + 'static {
    fn authenticate(
        &self,
        principal: &VerifiedPrincipal,
        token: &str,
    ) -> impl Future<Output = Result<Principal, PolicyDenial>> + Send;
}

impl<T: AuthenticationPolicy> AuthenticationPolicy for Arc<T> {
    fn authenticate(
        &self,
        principal: &VerifiedPrincipal,
        token: &str,
    ) -> impl Future<Output = Result<Principal, PolicyDenial>> + Send {
        T::authenticate(self, principal, token)
    }
}

/// Uses the request's verified identity and scopes without additional live checks.
///
/// JWT revocation takes effect at expiry. API-token principals use their stored
/// grants. Despite the name, this policy does not require a JWT. It trusts the
/// request's verifier to check API-token revocation and expiry against the current
/// store, as [`baukit_auth::ApiTokenVerifier`] does. It does not revalidate cached
/// principals.
pub struct JwtOnlyPolicy;

impl AuthenticationPolicy for JwtOnlyPolicy {
    async fn authenticate(
        &self,
        principal: &VerifiedPrincipal,
        _token: &str,
    ) -> Result<Principal, PolicyDenial> {
        Ok(principal.clone().into())
    }
}

/// A product policy, or Keycloak introspection when the deployment configures it.
pub enum SelectedPolicy<P = JwtOnlyPolicy> {
    Product(P),
    KeycloakIntrospection(Box<crate::KeycloakIntrospectionPolicy>),
}

impl<P> From<crate::KeycloakIntrospectionPolicy> for SelectedPolicy<P> {
    fn from(policy: crate::KeycloakIntrospectionPolicy) -> Self {
        Self::KeycloakIntrospection(Box::new(policy))
    }
}

impl<P: AuthenticationPolicy> AuthenticationPolicy for SelectedPolicy<P> {
    async fn authenticate(
        &self,
        principal: &VerifiedPrincipal,
        token: &str,
    ) -> Result<Principal, PolicyDenial> {
        match self {
            Self::Product(policy) => policy.authenticate(principal, token).await,
            Self::KeycloakIntrospection(policy) => policy.authenticate(principal, token).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn selected_product_policy_delegates_to_the_product() {
        let verified = VerifiedPrincipal::new("alice");
        let policy: SelectedPolicy = SelectedPolicy::Product(JwtOnlyPolicy);

        let principal = policy.authenticate(&verified, "token").await;

        assert_eq!(principal, Ok(verified.into()));
    }
}
