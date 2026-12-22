use std::{sync::Arc, time::Duration};

use jiff_sqlx::ToSqlx as _;
use sqlx::{Executor as _, PgConnection, PgPool, Postgres, pool::PoolConnection};
use tokio::{sync::Semaphore, time::timeout};
use uuid::Uuid;

use super::{AnswerShare, Claim, pooled_transaction::PooledTransaction};

/// How long one round of answers may take, with the wait for a connection. The next round starts at
/// once after one that took that long, so an owner answers in less than two of them once the
/// database is back.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);
/// How much of it the kept connection gets. It may be dead, and nothing tells.
const KEPT_LIMIT: Duration = Duration::from_millis(300);
/// How long a connection without an answer counts. After that another one may be in the same place.
const SILENT_ANSWER: Duration = Duration::from_mins(1);

/// What the task that answers challenges has of the pool.
pub struct PostgresAnswers {
    share: AnswerShare,
    kept: Option<PoolConnection<Postgres>>,
}

impl PostgresAnswers {
    pub(super) const fn new(share: AnswerShare) -> Self {
        Self { share, kept: None }
    }

    /// See [`SessionStore::answer`](super::SessionStore::answer).
    pub(super) async fn send(
        &mut self,
        pool: &PgPool,
        open: &[Claim],
        released: &[Claim],
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let round = async {
            if let Some(kept) = self.kept.take() {
                let answered = answer(kept, &self.share.backends, open, released);
                if let Ok(Ok(answered)) = timeout(KEPT_LIMIT, answered).await {
                    return Ok(answered);
                }
            }
            let connection = pool.acquire().await?;
            answer(connection, &self.share.backends, open, released).await
        };
        let (connection, deleted) = timeout(ANSWER_LIMIT, round)
            .await
            .unwrap_or(Err(sqlx::Error::PoolTimedOut))?;
        self.kept = self.share.keeps_connection.then_some(connection);
        Ok(deleted)
    }
}

/// Without room among the `backends` it leaves the database alone.
async fn answer(
    connection: PoolConnection<Postgres>,
    backends: &Arc<Semaphore>,
    open: &[Claim],
    released: &[Claim],
) -> Result<(PoolConnection<Postgres>, Vec<Uuid>), sqlx::Error> {
    let backend = Arc::clone(backends)
        .try_acquire_owned()
        .map_err(|_| sqlx::Error::PoolTimedOut)?;
    let mut transaction = PooledTransaction::closed_on_drop(connection);
    transaction.begin().await?;
    transaction.count_after_drop(Arc::new(backend), SILENT_ANSWER);
    let connection = transaction.connection()?;
    connection
        .execute(
            "SET LOCAL synchronous_commit = off; SET LOCAL statement_timeout = '2s';
             SET LOCAL idle_in_transaction_session_timeout = '2s'",
        )
        .await?;
    withdraw_challenges(connection, open).await?;
    let deleted = delete_reservations(connection, released).await?;
    Ok((transaction.commit().await?, deleted))
}

async fn withdraw_challenges(
    connection: &mut PgConnection,
    claims: &[Claim],
) -> Result<(), sqlx::Error> {
    let expiries: Vec<_> = claims
        .iter()
        .map(|claim| claim.unchallenged.to_sqlx())
        .collect();
    let (ids, owners) = keys(claims);
    sqlx::query(
        "UPDATE baukit_auth_browser_sessions session SET idle_expires_at = claim.expiry
         FROM (
             SELECT row.id, claims.expiry FROM baukit_auth_browser_sessions row
             JOIN unnest($1::uuid[], $2::bytea[], $3::timestamptz[]) AS claims (id, owner, expiry)
                 ON claims.id = row.id AND claims.owner = row.secret_hash
             WHERE row.idle_expires_at <> claims.expiry
             FOR UPDATE OF row SKIP LOCKED
         ) claim WHERE session.id = claim.id",
    )
    .bind(ids)
    .bind(owners)
    .bind(expiries)
    .execute(connection)
    .await?;
    Ok(())
}

/// Returns the ids of the deleted rows. One that another transaction holds stays.
async fn delete_reservations(
    connection: &mut PgConnection,
    claims: &[Claim],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if claims.is_empty() {
        return Ok(Vec::new());
    }
    let (ids, owners) = keys(claims);
    sqlx::query_scalar(
        "DELETE FROM baukit_auth_browser_sessions WHERE id IN (
             SELECT row.id FROM baukit_auth_browser_sessions row
             JOIN unnest($1::uuid[], $2::bytea[]) AS claims (id, owner)
                 ON claims.id = row.id AND claims.owner = row.secret_hash
             FOR UPDATE OF row SKIP LOCKED
         ) RETURNING id",
    )
    .bind(ids)
    .bind(owners)
    .fetch_all(connection)
    .await
}

fn keys(claims: &[Claim]) -> (Vec<Uuid>, Vec<Vec<u8>>) {
    claims
        .iter()
        .map(|claim| (claim.id, claim.owner.clone()))
        .unzip()
}
