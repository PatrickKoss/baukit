use std::{collections::BTreeSet, future::Future};

use baukit_audit::{AuditAction, AuditError, AuditEvents, Code};
use jiff::Timestamp;
use uuid::Uuid;

use super::{ApiTokenError, ApiTokenStoreError};

/// Maps a token owner to the account key every audit emitter uses: the authentication subject
/// that login, export and erasure record. Erasure forgets that key, so token entries must name
/// it too.
pub trait ApiTokenAuditAccount: Send + Sync {
    /// # Errors
    ///
    /// [`ApiTokenStoreError`] when the owner cannot be resolved; the call then fails.
    fn subject_of(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<String, ApiTokenStoreError>> + Send;
}

/// The owner id is the authentication subject, as [`super::ApiTokenVerifier`] assumes.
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
pub(super) enum TokenChange<'a> {
    Created(&'a BTreeSet<String>),
    Revoked,
}

pub(crate) fn permission_codes(
    permissions: &BTreeSet<String>,
) -> Result<BTreeSet<Code>, AuditError> {
    permissions
        .iter()
        .map(|permission| Code::new(permission))
        .collect()
}

impl<A: AuditEvents, K: ApiTokenAuditAccount> TokenAudit<A, K> {
    pub(super) async fn record(
        &self,
        change: TokenChange<'_>,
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
        let permissions = match change {
            TokenChange::Created(grants) => permission_codes(grants).map_err(failed)?,
            TokenChange::Revoked => BTreeSet::new(),
        };
        let action = match change {
            TokenChange::Created(_) => AuditAction::ApiTokenCreated {
                account,
                token_id,
                permissions: &permissions,
            },
            TokenChange::Revoked => AuditAction::ApiTokenRevoked { account, token_id },
        };
        self.events.record(action, at).await.map_err(failed)
    }
}

fn failed(error: AuditError) -> ApiTokenError {
    ApiTokenError::Storage(ApiTokenStoreError::internal(error))
}
