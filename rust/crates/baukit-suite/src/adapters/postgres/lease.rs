use baukit_jobs::{JobLease, PostgresJobStore};
use jiff::Timestamp;

use super::{PostgresSuiteLinkStore, SuiteTransaction, changed, storage};
use crate::domain::SUITE_DELIVERY_WITHHELD;
use crate::ports::{DeliveryLease, SuiteLinkStore, SuiteStoreError};

/// Finishes the leased delivery job in the caller's transaction.
pub(super) async fn complete(
    store: &PostgresSuiteLinkStore,
    tx: &mut SuiteTransaction,
    lease: &DeliveryLease,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let held = PostgresJobStore::new(store.pool.clone())
        .complete_lease_in_transaction(
            tx,
            &JobLease::new(lease.job_id, lease.worker_id.clone(), lease.attempt),
            now,
        )
        .await
        .map_err(storage)?;
    if held {
        Ok(())
    } else {
        Err(storage("suite delivery lease was lost"))
    }
}

/// Finishes the leased delivery job and marks its row as withheld.
pub(super) async fn withhold(
    store: &PostgresSuiteLinkStore,
    lease: &DeliveryLease,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let mut tx = store.begin_transaction().await?;
    complete(store, &mut tx, lease, now).await?;
    changed(
        sqlx::query("UPDATE job_outbox SET last_error=$2 WHERE id=$1")
            .bind(lease.job_id)
            .bind(SUITE_DELIVERY_WITHHELD)
            .execute(&mut *tx)
            .await
            .map_err(storage)?
            .rows_affected(),
    )?;
    store.commit_transaction(tx).await
}
