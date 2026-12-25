use baukit_audit::{AuditAction, ChangedConsent, ConsentChange, TransactionalAuditEvents};
use baukit_core::savepoint::{lend_transaction, take_back_transaction};
use jiff::Timestamp;
use sqlx::PgConnection;

use super::{
    ConsentError, erase_consents,
    postgres::{active_consents, code, lock_consents, store_error},
};
use crate::lent::warn_of;

/// Records a withdrawal for each active consent of `account` and deletes its consent records. Returns the
/// number of deleted records.
///
/// Each withdrawal says when the consent was given, so the audit log can prove the consent after the records
/// are gone. Call it in the erasure transaction of the product, behind the erasure fence and before the
/// `subject_erased` entry. That entry deletes the pseudonym of the account.
///
/// # Errors
///
/// [`ConsentError::Store`] when a statement or the audit log fails.
pub async fn withdraw_and_erase_consents<A: TransactionalAuditEvents>(
    connection: &mut PgConnection,
    audit: &A,
    account: &str,
    at: Timestamp,
) -> Result<u64, ConsentError> {
    lock_consents(&mut *connection, account).await?;
    let active = active_consents(&mut *connection, account).await?;
    for (purpose, policy_version, given_at) in active {
        let withdrawal = AuditAction::ConsentChanged(ChangedConsent {
            account,
            purpose: &code(&purpose)?,
            policy_version: &code(&policy_version)?,
            change: ConsentChange::Withdrawn,
            given_at: Some(given_at),
        });
        lend_transaction(&mut *connection)
            .await
            .map_err(store_error)?;
        audit
            .record_in(&mut *connection, withdrawal, at)
            .await
            .map_err(store_error)?;
        take_back_transaction(&mut *connection)
            .await
            .inspect_err(warn_of("TransactionalAuditEvents::record_in"))
            .map_err(store_error)?;
    }
    erase_consents(connection, account)
        .await
        .map_err(store_error)
}
