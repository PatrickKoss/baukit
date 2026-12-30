//! The cookies of the sessions that a profile erasure ended.

use std::{fmt, num::NonZeroU32};

use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::time::timeout;
use uuid::Uuid;

use crate::postgres::{PURGE_LIMIT, purged};

/// One row of `baukit_auth_erased_sessions`.
#[derive(Clone)]
pub struct ErasedSession {
    pub(crate) family_id: Uuid,
    pub(crate) secret_hash: Vec<u8>,
    pub(crate) expires_at: Timestamp,
}

impl fmt::Debug for ErasedSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ErasedSession")
            .field("family_id", &self.family_id)
            .field("secret_hash", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Keeps the cookies of the subject that a browser may still send: the newest one of each live
/// family, and the ones before it while no newer cookie was used.
pub(super) async fn keep_erased(
    connection: &mut PgConnection,
    subject: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH RECURSIVE presentable AS (
             SELECT id, family_id, secret_hash,
                    LEAST(idle_expires_at, absolute_expires_at) AS expires_at,
                    last_used_at <> created_at AS was_presented
             FROM baukit_auth_browser_sessions
             WHERE subject = $1 AND rotated_to IS NULL AND revoked_at IS NULL
             UNION ALL
             SELECT older.id, older.family_id, older.secret_hash,
                    LEAST(older.idle_expires_at, older.absolute_expires_at),
                    older.last_used_at <> older.created_at
             FROM baukit_auth_browser_sessions older
             JOIN presentable newer ON older.rotated_to = newer.id
             WHERE older.subject = $1 AND older.revoked_at IS NULL AND NOT newer.was_presented
         )
         INSERT INTO baukit_auth_erased_sessions (id, family_id, secret_hash, expires_at)
         SELECT id, family_id, secret_hash, expires_at FROM presentable
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(subject)
    .execute(connection)
    .await?;
    Ok(())
}

pub(super) async fn erased_session(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<ErasedSession>, sqlx::Error> {
    let row: Option<(Uuid, Vec<u8>, SqlTimestamp)> = sqlx::query_as(
        "SELECT family_id, secret_hash, expires_at FROM baukit_auth_erased_sessions WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(connection)
    .await?;
    Ok(
        row.map(|(family_id, secret_hash, expires_at)| ErasedSession {
            family_id,
            secret_hash,
            expires_at: expires_at.to_jiff(),
        }),
    )
}

pub(super) async fn forget_erased_family(
    connection: &mut PgConnection,
    family_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM baukit_auth_erased_sessions WHERE family_id = $1")
        .bind(family_id)
        .execute(connection)
        .await?;
    Ok(())
}

async fn purge_erased_sessions<'e, E>(
    executor: E,
    now: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT id FROM baukit_auth_erased_sessions
             WHERE expires_at < $1 ORDER BY expires_at LIMIT $2 FOR UPDATE SKIP LOCKED)
         DELETE FROM baukit_auth_erased_sessions WHERE id IN (SELECT id FROM batch)",
    )
    .bind(now.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected())
}

pub(super) fn purges(pool: &PgPool) -> Purges {
    let pool = pool.clone();
    Purges::new().with("baukit_auth_erased_sessions", move |now| {
        let pool = pool.clone();
        async move {
            let mut connection = pool.acquire().await?;
            let purge = purge_erased_sessions(&mut *connection, now, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
        }
    })
}
