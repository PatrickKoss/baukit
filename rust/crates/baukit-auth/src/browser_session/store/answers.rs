use std::{pin::pin, sync::Arc, time::Duration};

use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx as _};
use sqlx::{PgPool, Postgres, pool::PoolConnection};
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    AnswerShare, Claim,
    pooled_transaction::{PooledTransaction, SILENT_BACKEND},
};

/// How long one round of answers may take, with the wait for a connection. The next round starts at
/// once after one that took that long, so an owner answers in less than two of them once the
/// database is back.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);
/// How long the kept connection is the only one that a round uses. It may be dead, and nothing
/// tells. A slow one can still answer after that.
const KEPT_LIMIT: Duration = Duration::from_millis(300);

/// Withdraws the challenges of the claims with an expiry, deletes the rows of the others and
/// returns their ids. A row that another transaction holds stays. An owner has one claim per row.
///
/// It is one statement, so an owner far from its database needs one round trip once the connection
/// knows it. PostgreSQL reads `synchronous_commit` when the statement commits, and the setting ends
/// with it, also behind a pooler.
const ANSWER: &str = "WITH claim AS (
        SELECT row.id, claims.expiry
        FROM set_config('synchronous_commit', 'off', true),
            unnest($1::uuid[], $2::bytea[], $3::timestamptz[]) AS claims (id, owner, expiry)
        JOIN baukit_auth_browser_sessions row
            ON row.id = claims.id AND row.secret_hash = claims.owner
        WHERE claims.expiry IS NULL OR row.idle_expires_at <> claims.expiry
        FOR UPDATE OF row SKIP LOCKED
    ), withdrawn AS (
        UPDATE baukit_auth_browser_sessions session SET idle_expires_at = claim.expiry
        FROM claim WHERE session.id = claim.id AND claim.expiry IS NOT NULL
    )
    DELETE FROM baukit_auth_browser_sessions session
    USING claim WHERE session.id = claim.id AND claim.expiry IS NULL
    RETURNING session.id";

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
        let answers = Answers::new(open, released);
        let kept = self.kept.take();
        let round = async {
            let Some(kept) = kept else {
                return self.borrow(pool, &answers).await;
            };
            // Nobody knows whether the database sees this connection, so it is not counted.
            let mut kept = pin!(send(PooledTransaction::closed_on_drop(kept), &answers));
            match timeout(KEPT_LIMIT, &mut kept).await {
                Ok(Ok(answered)) => return Ok(answered),
                Ok(Err(_)) => return self.borrow(pool, &answers).await,
                Err(_) => {}
            }
            tokio::select! {
                Ok(answered) = kept => Ok(answered),
                borrowed = self.borrow(pool, &answers) => borrowed,
            }
        };
        let (connection, deleted) = timeout(ANSWER_LIMIT, round)
            .await
            .unwrap_or(Err(sqlx::Error::PoolTimedOut))?;
        self.kept = self.share.keeps_connection.then_some(connection);
        Ok(deleted)
    }

    /// Without room among the backends it leaves the database alone.
    async fn borrow(&self, pool: &PgPool, answers: &Answers) -> Result<Answered, sqlx::Error> {
        let backend = Arc::clone(&self.share.backends)
            .try_acquire_owned()
            .map_err(|_| sqlx::Error::PoolTimedOut)?;
        let connection = pool.acquire().await?;
        let backend = Arc::new(backend);
        let transaction = PooledTransaction::given_up_on_drop(connection, backend, SILENT_BACKEND);
        send(transaction, answers).await
    }
}

/// The connection, and the ids of the deleted rows.
type Answered = (PoolConnection<Postgres>, Vec<Uuid>);

async fn send(
    mut transaction: PooledTransaction,
    answers: &Answers,
) -> Result<Answered, sqlx::Error> {
    let deleted = sqlx::query_scalar(ANSWER)
        .bind(&answers.ids)
        .bind(&answers.owners)
        .bind(&answers.expiries)
        .fetch_all(transaction.connection()?)
        .await?;
    Ok((transaction.ended()?, deleted))
}

/// The claims as the arrays that [`ANSWER`] takes. A released one has no expiry.
struct Answers {
    ids: Vec<Uuid>,
    owners: Vec<Vec<u8>>,
    expiries: Vec<Option<SqlTimestamp>>,
}

impl Answers {
    fn new(open: &[Claim], released: &[Claim]) -> Self {
        let claims = || open.iter().chain(released);
        let unchallenged = open.iter().map(|claim| Some(claim.unchallenged.to_sqlx()));
        Self {
            ids: claims().map(|claim| claim.id).collect(),
            owners: claims().map(|claim| claim.owner.clone()).collect(),
            expiries: unchallenged.chain(released.iter().map(|_| None)).collect(),
        }
    }
}
