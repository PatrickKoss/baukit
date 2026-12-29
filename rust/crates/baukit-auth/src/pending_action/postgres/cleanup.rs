use std::num::NonZeroU32;

use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::time::timeout;
use uuid::Uuid;

use crate::postgres::{PURGE_LIMIT, purged};

/// How long a decided action stays in the list.
const DECIDED_ACTION_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

/// Deletes every action of one account and returns how many rows went.
///
/// An owner foreign key with `ON DELETE CASCADE` does the same. In an erasure, call it before the
/// product's own rows, because an approval locks its action before the rows that it changes. The
/// payload of a job that an approval enqueued is a second copy, so delete those jobs too.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_pending_actions<'e, E>(
    executor: E,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM pending_actions WHERE owner_id = $1")
        .bind(owner_id)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Cancels one batch of actions that expired at `now` without an answer, which drops their payload,
/// and deletes one batch of actions decided before `cutoff`.
///
/// Returns the larger of the two numbers. Call it again until it returns less than `limit`. Rows locked
/// by a concurrent writer are skipped, not waited on.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_pending_actions(
    connection: &mut PgConnection,
    now: Timestamp,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error> {
    let cancelled = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT id FROM pending_actions
             WHERE state = 'pending' AND expires_at <= $1
             ORDER BY expires_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         UPDATE pending_actions SET state = 'cancelled', decided_at = $1, payload = NULL
         WHERE id IN (SELECT id FROM batch)",
    )
    .bind(now.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(&mut *connection)
    .await?
    .rows_affected();
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT id FROM pending_actions
             WHERE decided_at < $1
             ORDER BY decided_at
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM pending_actions WHERE id IN (SELECT id FROM batch)",
    )
    .bind(cutoff.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(connection)
    .await?
    .rows_affected();
    Ok(cancelled.max(deleted))
}

pub(crate) fn purges(pool: &PgPool) -> Purges {
    let pool = pool.clone();
    Purges::new().with("pending_actions", move |now| {
        let pool = pool.clone();
        async move {
            let before = cutoff(now, DECIDED_ACTION_RETENTION);
            let mut connection = pool.acquire().await?;
            let purge = purge_pending_actions(&mut connection, now, before, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|done| PurgeBatch::of(done, PURGE_BATCH))
        }
    })
}
