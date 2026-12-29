use std::{fmt, future::Future};

use baukit_audit::{AuditEvents, NoAuditEvents};
use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::database_cause,
};

use super::{
    ApiToken, ApiTokenAuditAccount, ApiTokenError, ApiTokenService, ApiTokenStore,
    ApiTokenStoreError, OwnerIdIsSubject,
};
use crate::failure_log::LineLimit;
use crate::{IdentityVerifier, Principal, VerificationError};

/// Verifier that accepts API tokens and delegates everything else.
///
/// Wrap the product's OIDC verifier so one bearer header serves both kinds:
/// credentials carrying the token marker are verified against the store, and
/// anything else falls through to the JWT path. A marked credential never
/// reaches the JWT verifier, so a malformed token cannot be probed twice.
///
/// The produced [`Principal`] carries the subject that the service's [`ApiTokenAuditAccount`] resolves for
/// the token owner, no issuer, and the verified token metadata returned by the store. Without
/// [`ApiTokenService::with_audit_account`] the owner id is the subject.
pub struct ApiTokenVerifier<S, F, A = NoAuditEvents, K = OwnerIdIsSubject, C = SystemClock> {
    tokens: ApiTokenService<S, A, K, C>,
    fallback: F,
    store_failures: LineLimit<&'static str>,
}

impl<S, F: Clone, A: Clone, K: Clone, C: Clone> Clone for ApiTokenVerifier<S, F, A, K, C> {
    fn clone(&self) -> Self {
        Self {
            tokens: self.tokens.clone(),
            fallback: self.fallback.clone(),
            store_failures: LineLimit::new(),
        }
    }
}

impl<S, F, A, K, C> ApiTokenVerifier<S, F, A, K, C>
where
    S: ApiTokenStore,
    F: IdentityVerifier,
    A: AuditEvents,
    K: ApiTokenAuditAccount,
    C: Clock,
{
    /// Chains the token service in front of an existing identity verifier.
    #[must_use]
    pub const fn new(tokens: ApiTokenService<S, A, K, C>, fallback: F) -> Self {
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
        match self.subject_and_token(presented).await {
            Ok((subject, token)) => Ok(Principal::from_stored_api_token(subject, token)),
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

    async fn subject_and_token(
        &self,
        presented: &str,
    ) -> Result<(String, ApiToken), ApiTokenError> {
        let token = self.tokens.verify(presented).await?;
        let account = &self.tokens.audit.account;
        let subject = account
            .subject_of(token.owner_id)
            .await
            .map_err(ApiTokenError::Storage)?;
        Ok((subject, token))
    }
}

impl<S, F, A, K, C> fmt::Debug for ApiTokenVerifier<S, F, A, K, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiTokenVerifier")
            .field("tokens", &self.tokens)
            .finish_non_exhaustive()
    }
}

impl<S, F, A, K, C> IdentityVerifier for ApiTokenVerifier<S, F, A, K, C>
where
    S: ApiTokenStore,
    F: IdentityVerifier,
    A: AuditEvents + 'static,
    K: ApiTokenAuditAccount + 'static,
    C: Clock,
{
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        self.verify_bearer(token)
    }
}
