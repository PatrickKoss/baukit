use baukit_jobs::{JobLease, PostgresJobStore};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use uuid::Uuid;

use super::{PostgresSuiteLinkStore, SuiteTransaction, changed, invalid, lock_owner, storage};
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

/// Stamps the link of a withheld event, under the owner and link locks. A link the cleanup or a
/// user deleted meanwhile leaves nothing to stamp.
async fn stamp_link(
    tx: &mut SuiteTransaction,
    job_id: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let link_id: Option<String> =
        sqlx::query_scalar("SELECT payload->>'link_id' FROM job_outbox WHERE id=$1")
            .bind(job_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .flatten();
    let Some(link_id) = link_id else {
        return Ok(());
    };
    let link_id: Uuid = link_id
        .parse()
        .map_err(|_| invalid(format_args!("payload field link_id of job {job_id}")))?;
    let owner: Option<Uuid> = sqlx::query_scalar("SELECT user_id FROM suite_links WHERE id=$1")
        .bind(link_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
    let Some(owner) = owner else {
        return Ok(());
    };
    lock_owner(tx, owner).await?;
    sqlx::query("UPDATE suite_links SET last_withheld_at=$3 WHERE id=$1 AND user_id=$2")
        .bind(link_id)
        .bind(owner)
        .bind(now.to_sqlx())
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
    Ok(())
}

/// Finishes the leased delivery job, marks its row as withheld and stamps the link.
pub(super) async fn withhold(
    store: &PostgresSuiteLinkStore,
    lease: &DeliveryLease,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let mut tx = store.begin_system_transaction().await?;
    stamp_link(&mut tx, lease.job_id, now).await?;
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
