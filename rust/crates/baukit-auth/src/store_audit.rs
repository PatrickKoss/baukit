use baukit_audit::{AuditAction, AuditError, NoAuditEvents, TransactionalAuditEvents};
use baukit_core::{
    error_text::database_error_without_values,
    savepoint::{lend_transaction, take_back_transaction},
};
use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{ApiTokenAuditAccount, ApiTokenStoreError, OwnerIdIsSubject};

/// Writes the audit entry of a store's change in the transaction of that change.
#[derive(Clone, Debug)]
pub(crate) struct StoreAudit<A = NoAuditEvents, K = OwnerIdIsSubject> {
    events: A,
    account: K,
}

impl StoreAudit {
    pub(crate) const NONE: Self = Self {
        events: NoAuditEvents,
        account: OwnerIdIsSubject,
    };
}

impl<A, K> StoreAudit<A, K> {
    pub(crate) fn with_events<B>(self, events: B) -> StoreAudit<B, K> {
        StoreAudit {
            events,
            account: self.account,
        }
    }

    pub(crate) fn with_account<J>(self, account: J) -> StoreAudit<A, J> {
        StoreAudit {
            events: self.events,
            account,
        }
    }
}

impl<A: TransactionalAuditEvents, K: ApiTokenAuditAccount> StoreAudit<A, K> {
    /// Resolve the account before the transaction, since the resolver may take a second connection.
    pub(crate) async fn account_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        self.account.subject_of(owner_id).await
    }

    pub(crate) async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, AuditError> {
        self.events.begin(pool).await
    }

    /// Commits the change together with its entry, or neither.
    pub(crate) async fn commit_recorded(
        &self,
        mut transaction: Transaction<'_, Postgres>,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        lend_transaction(&mut transaction).await?;
        self.events.record_in(&mut transaction, action, at).await?;
        take_back_transaction(&mut transaction)
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    hook = "TransactionalAuditEvents::record_in",
                    error = database_error_without_values(error),
                    "a hook left a transaction that cannot commit"
                );
            })?;
        Ok(transaction.commit().await?)
    }
}
