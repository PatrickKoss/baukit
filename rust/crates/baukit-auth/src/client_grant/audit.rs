use std::collections::BTreeSet;

use baukit_audit::{
    AuditAction, ChangedClientGrant, GrantChange, NoAuditEvents, TransactionalAuditEvents,
};
use baukit_core::{
    error_text::database_error_without_values,
    savepoint::{lend_transaction, take_back_transaction},
};
use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::ClientGrantStoreError;
use crate::{ApiTokenAuditAccount, OwnerIdIsSubject, api_token::permission_codes};

/// Writes a `client_grant_changed` entry in the transaction of the change.
#[derive(Clone, Debug)]
pub(super) struct GrantAudit<A = NoAuditEvents, K = OwnerIdIsSubject> {
    pub(super) events: A,
    pub(super) account: K,
}

/// A stored change that has no entry yet.
pub(super) struct ChangedGrant<'a> {
    pub(super) id: Uuid,
    pub(super) change: GrantChange,
    pub(super) permissions: &'a BTreeSet<String>,
    pub(super) at: Timestamp,
}

impl<A: TransactionalAuditEvents, K: ApiTokenAuditAccount> GrantAudit<A, K> {
    /// Resolve the account before the transaction, since the resolver may take a second connection.
    pub(super) async fn account_of(&self, owner_id: Uuid) -> Result<String, ClientGrantStoreError> {
        self.account
            .subject_of(owner_id)
            .await
            .map_err(ClientGrantStoreError::new)
    }

    pub(super) async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, ClientGrantStoreError> {
        self.events
            .begin(pool)
            .await
            .map_err(ClientGrantStoreError::new)
    }

    /// Commits the change together with its entry, or neither.
    pub(super) async fn commit_recorded(
        &self,
        mut transaction: Transaction<'_, Postgres>,
        account: &str,
        changed: ChangedGrant<'_>,
    ) -> Result<(), ClientGrantStoreError> {
        let permissions =
            permission_codes(changed.permissions).map_err(ClientGrantStoreError::new)?;
        let action = AuditAction::ClientGrantChanged(ChangedClientGrant {
            account,
            grant_id: changed.id,
            change: changed.change,
            permissions: &permissions,
        });
        lend_transaction(&mut transaction)
            .await
            .map_err(ClientGrantStoreError::new)?;
        self.events
            .record_in(&mut transaction, action, changed.at)
            .await
            .map_err(ClientGrantStoreError::new)?;
        take_back_transaction(&mut transaction)
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    hook = "TransactionalAuditEvents::record_in",
                    error = database_error_without_values(error),
                    "a hook left a transaction that cannot commit"
                );
            })
            .map_err(ClientGrantStoreError::new)?;
        transaction
            .commit()
            .await
            .map_err(ClientGrantStoreError::new)
    }
}
