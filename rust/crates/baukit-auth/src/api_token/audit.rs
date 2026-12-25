use std::{collections::BTreeSet, future::Future};

#[cfg(feature = "sqlx-postgres")]
use baukit_audit::TransactionalAuditEvents;
use baukit_audit::{AuditAction, AuditError, AuditEvents, Code};
use jiff::Timestamp;
#[cfg(feature = "sqlx-postgres")]
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(feature = "sqlx-postgres")]
use super::{ApiToken, ApiTokenService};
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

#[cfg(feature = "sqlx-postgres")]
impl<S, A: TransactionalAuditEvents, K, C> ApiTokenService<S, A, K, C> {
    /// Records the creation of `token` on `connection`, the transaction that inserted it with
    /// [`insert_api_token`](crate::insert_api_token). So the token and its entry commit together or not at all.
    ///
    /// `subject` is the authentication subject of the owner, the name that an erasure forgets.
    ///
    /// # Errors
    ///
    /// [`ApiTokenError::Storage`] when the audit log fails. Roll the transaction back then.
    pub async fn record_created_in(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        token: &ApiToken,
    ) -> Result<(), ApiTokenError> {
        let permissions = permission_codes(&token.grants).map_err(failed)?;
        let action = AuditAction::ApiTokenCreated {
            account: subject,
            token_id: token.id,
            permissions: &permissions,
        };
        self.audit
            .events
            .record_in(connection, action, token.created_at)
            .await
            .map_err(failed)
    }
}
