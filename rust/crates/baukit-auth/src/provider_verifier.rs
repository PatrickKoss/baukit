use crate::{
    ClerkMcpVerifier, ClerkOAuthVerifier, ClerkVerifier, IdentityVerifier, MultiIssuerVerifier,
    OidcVerifier, Principal, VerificationError, WorkOsVerifier,
};

/// One of the built-in verifiers, chosen from configuration at startup.
///
/// Products that pick the identity provider at runtime hold this enum instead
/// of a trait object, for example as `AuthState<ProviderVerifier>`.
#[derive(Clone, Debug)]
pub enum ProviderVerifier {
    /// Standard OIDC discovery and JWKS.
    Oidc(OidcVerifier),
    /// Several issuers routed by the token's `iss` claim.
    MultiIssuer(MultiIssuerVerifier),
    /// Clerk session tokens.
    Clerk(ClerkVerifier),
    /// Clerk OAuth access tokens.
    ClerkOAuth(ClerkOAuthVerifier),
    /// Clerk tokens for an MCP resource.
    ClerkMcp(ClerkMcpVerifier),
    /// WorkOS access tokens.
    WorkOs(WorkOsVerifier),
}

impl IdentityVerifier for ProviderVerifier {
    async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        match self {
            Self::Oidc(verifier) => verifier.verify(token).await,
            Self::MultiIssuer(verifier) => verifier.verify(token).await,
            Self::Clerk(verifier) => verifier.verify(token).await,
            Self::ClerkOAuth(verifier) => verifier.verify(token).await,
            Self::ClerkMcp(verifier) => verifier.verify(token).await,
            Self::WorkOs(verifier) => verifier.verify(token).await,
        }
    }
}

macro_rules! from_verifier {
    ($($variant:ident($verifier:ty)),* $(,)?) => {
        $(impl From<$verifier> for ProviderVerifier {
            fn from(verifier: $verifier) -> Self {
                Self::$variant(verifier)
            }
        })*
    };
}

from_verifier!(
    Oidc(OidcVerifier),
    MultiIssuer(MultiIssuerVerifier),
    Clerk(ClerkVerifier),
    ClerkOAuth(ClerkOAuthVerifier),
    ClerkMcp(ClerkMcpVerifier),
    WorkOs(WorkOsVerifier),
);

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn routes_to_the_wrapped_verifier() {
        let verifier = ProviderVerifier::from(
            ClerkVerifier::from_jwks_uri(
                "https://clerk.example",
                ["https://app.example"],
                "https://clerk.example/.well-known/jwks.json",
            )
            .expect("valid clerk config"),
        );
        assert!(matches!(verifier, ProviderVerifier::Clerk(_)));
        assert!(matches!(
            verifier.verify("not-a-jwt").await,
            Err(VerificationError::MalformedToken)
        ));
    }
}
