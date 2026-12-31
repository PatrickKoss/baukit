use std::num::NonZeroU32;

use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp, civil::Date};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::time::timeout;
use uuid::Uuid;

use super::{purge_spend_holds, usage_day};
use crate::postgres::{PURGE_LIMIT, purged};

/// How long the counts and the spend holds of a day stay.
const USAGE_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

pub(crate) fn limit_to_sql(limit: NonZeroU32) -> i64 {
    i64::from(limit.get())
}

pub(crate) fn limit_from_sql(limit: Option<i64>) -> Result<Option<NonZeroU32>, sqlx::Error> {
    limit
        .map(|limit| u32::try_from(limit).and_then(NonZeroU32::try_from))
        .transpose()
        .map_err(|error| sqlx::Error::Decode(error.into()))
}

/// Counts one write on `day`. Returns `false` and counts nothing when `limit` is reached.
///
/// The insert needs no check of its own, because a limit is at least 1.
pub(crate) async fn count_write(
    connection: &mut PgConnection,
    owner_id: Uuid,
    credential_id: Uuid,
    day: Date,
    limit: Option<NonZeroU32>,
) -> Result<bool, sqlx::Error> {
    let counted = sqlx::query(
        "INSERT INTO credential_usage AS used (owner_id, credential_id, day, writes)
         VALUES ($1, $2, $3, 1)
         ON CONFLICT (owner_id, credential_id, day) DO UPDATE SET writes = used.writes + 1
         WHERE $4::bigint IS NULL OR used.writes < $4",
    )
    .bind(owner_id)
    .bind(credential_id)
    .bind(day.to_sqlx())
    .bind(limit.map(limit_to_sql))
    .execute(connection)
    .await?
    .rows_affected();
    Ok(counted > 0)
}

/// Deletes the counts of every credential of one account and returns how many rows went.
///
/// An owner foreign key with `ON DELETE CASCADE` does the same. In an erasure, call it after
/// [`erase_owner_client_grants`](crate::client_grant::erase_owner_client_grants),
/// [`erase_owner_api_tokens`](crate::erase_owner_api_tokens) and
/// [`erase_owner_spend_holds`](super::erase_owner_spend_holds), because a write locks its credential
/// before it counts.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_credential_usage<'e, E>(
    executor: E,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM credential_usage WHERE owner_id = $1")
        .bind(owner_id)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Deletes one batch of the counts of days before the day of `cutoff`.
///
/// Returns the number of deleted rows. Call it again until it returns less than `limit`. Rows locked
/// by a concurrent writer are skipped, not waited on.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_credential_usage<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT owner_id, credential_id, day FROM credential_usage
             WHERE day < $1
             ORDER BY day
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM credential_usage
         WHERE (owner_id, credential_id, day) IN (SELECT owner_id, credential_id, day FROM batch)",
    )
    .bind(usage_day(cutoff).to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}

pub(crate) fn purges(pool: &PgPool) -> Purges {
    let (counts, holds) = (pool.clone(), pool.clone());
    let purges = Purges::new().with("spend_holds", move |now| {
        let pool = holds.clone();
        async move {
            let before = cutoff(now, USAGE_RETENTION);
            let mut connection = pool.acquire().await?;
            let purge = purge_spend_holds(&mut *connection, before, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
        }
    });
    purges.with("credential_usage", move |now| {
        let pool = counts.clone();
        async move {
            let before = cutoff(now, USAGE_RETENTION);
            let mut connection = pool.acquire().await?;
            let purge = purge_credential_usage(&mut *connection, before, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
        }
    })
}
