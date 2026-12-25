use std::future::Future;

use baukit_audit::{AuditAction, AuditEvents};
use jiff::Timestamp;
use uuid::Uuid;

use super::{ApiTokenError, ApiTokenStoreError};

/// Maps a token owner to the authentication subject that login, export and erasure use.
///
/// [`ApiTokenVerifier`](super::ApiTokenVerifier) gives the principal this subject, and the audit entries of
/// a token name it, so an erasure of the subject forgets them.
pub trait ApiTokenAuditAccount: Send + Sync {
    /// # Errors
    ///
    /// [`ApiTokenStoreError`] when the owner cannot be resolved; the call then fails.
    fn subject_of(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<String, ApiTokenStoreError>> + Send;
}

/// The owner id is the authentication subject.
#[derive(Clone, Copy, Debug, Default)]
pub struct OwnerIdIsSubject;

impl ApiTokenAuditAccount for OwnerIdIsSubject {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        Ok(owner_id.to_string())
    }
}

#[derive(Clone, Debug)]
pub(super) struct TokenAudit<A, K> {
    pub(super) events: A,
    pub(super) account: K,
}

#[derive(Clone, Copy)]
pub(super) enum TokenChange {
    Created,
    Revoked,
}

impl<A: AuditEvents, K: ApiTokenAuditAccount> TokenAudit<A, K> {
    pub(super) async fn record(
        &self,
        change: TokenChange,
        owner_id: Uuid,
        token_id: Uuid,
        at: Timestamp,
    ) -> Result<(), ApiTokenError> {
        let account = self
            .account
            .subject_of(owner_id)
            .await
            .map_err(ApiTokenError::Storage)?;
        let account = account.as_str();
        let action = match change {
            TokenChange::Created => AuditAction::ApiTokenCreated { account, token_id },
            TokenChange::Revoked => AuditAction::ApiTokenRevoked { account, token_id },
        };
        self.events
            .record(action, at)
            .await
            .map_err(|error| ApiTokenError::Storage(ApiTokenStoreError::internal(error)))
    }
}
