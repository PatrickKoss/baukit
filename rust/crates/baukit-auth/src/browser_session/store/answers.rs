use std::{sync::Arc, time::Duration};

use jiff_sqlx::ToSqlx as _;
use sqlx::{Executor as _, PgConnection, PgPool, Postgres, pool::PoolConnection};
use tokio::{sync::Semaphore, time::timeout};
use uuid::Uuid;

use super::{Claim, pooled_transaction::PooledTransaction};

/// How long one round of answers may take.
const ANSWER_LIMIT: Duration = Duration::from_secs(4);
/// The connections that the answers of an instance use: one, and another when the database went
/// silent on the first.
const ANSWER_BACKENDS: usize = 2;

/// The connection that answers challenges. It stays out of the pool between the answers, so that
/// they need no free one while the database is in trouble.
pub struct PostgresAnswers {
    open: Option<PoolConnection<Postgres>>,
    backends: Arc<Semaphore>,
}

impl Default for PostgresAnswers {
    fn default() -> Self {
        Self {
            open: None,
            backends: Arc::new(Semaphore::new(ANSWER_BACKENDS)),
        }
    }
}

impl PostgresAnswers {
    /// See [`SessionStore::answer`](super::SessionStore::answer).
    pub(super) async fn send(
        &mut self,
        pool: &PgPool,
        open: &[Claim],
        released: &[Claim],
    ) -> Result<bool, sqlx::Error> {
        let backend = Arc::clone(&self.backends)
            .try_acquire_owned()
            .map_err(|_| sqlx::Error::PoolTimedOut)?;
        let connection = match self.open.take() {
            Some(connection) => connection,
            None => pool.acquire().await?,
        };
        let transaction = PooledTransaction::given_up_on_drop(connection, Arc::new(backend));
        let (connection, gone) = timeout(ANSWER_LIMIT, answer(transaction, open, released))
            .await
            .unwrap_or(Err(sqlx::Error::PoolTimedOut))?;
        self.open = Some(connection);
        Ok(gone)
    }
}

async fn answer(
    mut transaction: PooledTransaction,
    open: &[Claim],
    released: &[Claim],
) -> Result<(PoolConnection<Postgres>, bool), sqlx::Error> {
    transaction.begin().await?;
    let connection = transaction.connection()?;
    connection
        .execute(
            "SET LOCAL synchronous_commit = off; SET LOCAL statement_timeout = '2s';
             SET LOCAL idle_in_transaction_session_timeout = '2s'",
        )
        .await?;
    withdraw_challenges(connection, open).await?;
    let gone = released.is_empty() || delete_reservations(connection, released).await?;
    Ok((transaction.commit().await?, gone))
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

/// Returns whether all of them are gone. One that another transaction holds stays.
async fn delete_reservations(
    connection: &mut PgConnection,
    claims: &[Claim],
) -> Result<bool, sqlx::Error> {
    let (ids, owners) = keys(claims);
    sqlx::query_scalar(
        "WITH released AS (
             SELECT row.id FROM baukit_auth_browser_sessions row
             JOIN unnest($1::uuid[], $2::bytea[]) AS claims (id, owner)
                 ON claims.id = row.id AND claims.owner = row.secret_hash
         ), deleted AS (
             DELETE FROM baukit_auth_browser_sessions WHERE id IN (
                 SELECT row.id FROM baukit_auth_browser_sessions row
                 WHERE row.id IN (SELECT id FROM released) FOR UPDATE SKIP LOCKED
             ) RETURNING id
         )
         SELECT (SELECT count(*) FROM released) = (SELECT count(*) FROM deleted)",
    )
    .bind(ids)
    .bind(owners)
    .fetch_one(connection)
    .await
}

fn keys(claims: &[Claim]) -> (Vec<Uuid>, Vec<Vec<u8>>) {
    claims
        .iter()
        .map(|claim| (claim.id, claim.owner.clone()))
        .unzip()
}
