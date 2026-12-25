use std::{fmt, future::Future};

use baukit_core::error_text::database_cause;

use super::{ApiTokenError, ApiTokenService, ApiTokenStore, ApiTokenStoreError};
use crate::failure_log::LineLimit;
use crate::{IdentityVerifier, Principal, VerificationError};

/// Verifier that accepts API tokens and delegates everything else.
///
/// Wrap the product's OIDC verifier so one bearer header serves both kinds:
/// credentials carrying the token marker are verified against the store, and
/// anything else falls through to the JWT path. A marked credential never
/// reaches the JWT verifier, so a malformed token cannot be probed twice.
///
/// The produced [`Principal`] carries the token owner as its subject, no
/// issuer, and the verified token metadata returned by the store.
pub struct ApiTokenVerifier<S, F> {
    tokens: ApiTokenService<S>,
    fallback: F,
    store_failures: LineLimit<&'static str>,
}

impl<S, F: Clone> Clone for ApiTokenVerifier<S, F> {
    fn clone(&self) -> Self {
        Self {
            tokens: self.tokens.clone(),
            fallback: self.fallback.clone(),
            store_failures: LineLimit::new(),
        }
    }
}

impl<S: ApiTokenStore, F: IdentityVerifier> ApiTokenVerifier<S, F> {
    /// Chains the token service in front of an existing identity verifier.
    #[must_use]
    pub const fn new(tokens: ApiTokenService<S>, fallback: F) -> Self {
        Self {
            tokens,
            fallback,
            store_failures: LineLimit::new(),
        }
    }

    async fn verify_bearer(&self, presented: &str) -> Result<Principal, VerificationError> {
        if !self.tokens.format().claims_format(presented) {
            return self.fallback.verify(presented).await;
        }
        match self.tokens.verify(presented).await {
            Ok(token) => Ok(Principal::from_api_token(token.owner_id.to_string(), token)),
            Err(ApiTokenError::Expired) => Err(VerificationError::Expired),
            Err(ApiTokenError::Storage(error)) => {
                let kind = match &error {
                    ApiTokenStoreError::Internal(_) => "internal",
                    ApiTokenStoreError::PolicyRejected(_) => "policy_rejected",
                };
                if self.store_failures.allows(kind) {
                    tracing::error!(
                        store_error_kind = kind,
                        cause = database_cause(&error),
                        "API token store verification failed"
                    );
                }
                Err(VerificationError::Unavailable)
            }
            Err(_) => Err(VerificationError::InvalidSignature),
        }
    }
}

impl<S, F> fmt::Debug for ApiTokenVerifier<S, F> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiTokenVerifier")
            .field("tokens", &self.tokens)
            .finish_non_exhaustive()
    }
}

impl<S: ApiTokenStore, F: IdentityVerifier> IdentityVerifier for ApiTokenVerifier<S, F> {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        self.verify_bearer(token)
    }
}
