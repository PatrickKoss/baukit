use std::{
    fmt::{Display, Write as _},
    pin::pin,
    sync::Arc,
    time::Duration,
};

use sqlx::{AssertSqlSafe, PgConnection, PgPool, Postgres, Row as _, pool::PoolConnection};
use tokio::time::timeout;
use uuid::Uuid;

use super::{AnswerShare, Claim, pooled_transaction::PooledTransaction};

/// How long one round of answers may take, with the wait for a connection. The next round starts at
/// once after one that took that long, so an owner answers in less than two of them once the
/// database is back.
const ANSWER_LIMIT: Duration = Duration::from_secs(1);
/// How long the kept connection is the only one that a round uses. It may be dead, and nothing
/// tells. A slow one can still answer after that.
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
        let answers = answers(open, released);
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
    async fn borrow(&self, pool: &PgPool, answers: &str) -> Result<Answered, sqlx::Error> {
        let backend = Arc::clone(&self.share.backends)
            .try_acquire_owned()
            .map_err(|_| sqlx::Error::PoolTimedOut)?;
        let connection = pool.acquire().await?;
        let backend = Arc::new(backend);
        let transaction = PooledTransaction::given_up_on_drop(connection, backend, SILENT_ANSWER);
        send(transaction, answers).await
    }
}

/// The connection, and the ids of the deleted rows.
type Answered = (PoolConnection<Postgres>, Vec<Uuid>);

async fn send(mut transaction: PooledTransaction, answers: &str) -> Result<Answered, sqlx::Error> {
    let deleted = run(transaction.connection()?, answers).await?;
    Ok((transaction.ended()?, deleted))
}

async fn run(connection: &mut PgConnection, answers: &str) -> Result<Vec<Uuid>, sqlx::Error> {
    let deleted = sqlx::raw_sql(AssertSqlSafe(answers)).fetch_all(connection);
    let deleted = deleted.await?;
    deleted.iter().map(|row| row.try_get(0)).collect()
}

/// Withdraws the challenges of the `open` claims, deletes the `released` ones and returns their
/// ids. A row that another transaction holds stays.
///
/// PostgreSQL runs statements that arrive together as one transaction and answers once, so an owner
/// far from its database needs one round trip. Such statements take no parameters. The settings end
/// with the transaction, also behind a pooler.
fn answers(open: &[Claim], released: &[Claim]) -> String {
    let (ids, owners) = keys(open);
    let expiries = array(open.iter().map(|claim| claim.unchallenged));
    let (released_ids, released_owners) = keys(released);
    format!(
        "SET LOCAL synchronous_commit = off;
         SET LOCAL statement_timeout = '2s';
         UPDATE baukit_auth_browser_sessions session SET idle_expires_at = claim.expiry
         FROM (
             SELECT row.id, claims.expiry FROM baukit_auth_browser_sessions row
             JOIN unnest('{ids}'::uuid[], '{owners}'::text[], '{expiries}'::timestamptz[])
                     AS claims (id, owner, expiry)
                 ON claims.id = row.id AND decode(claims.owner, 'hex') = row.secret_hash
             WHERE row.idle_expires_at <> claims.expiry
             FOR UPDATE OF row SKIP LOCKED
         ) claim WHERE session.id = claim.id;
         DELETE FROM baukit_auth_browser_sessions WHERE id IN (
             SELECT row.id FROM baukit_auth_browser_sessions row
             JOIN unnest('{released_ids}'::uuid[], '{released_owners}'::text[])
                     AS claims (id, owner)
                 ON claims.id = row.id AND decode(claims.owner, 'hex') = row.secret_hash
             FOR UPDATE OF row SKIP LOCKED
         ) RETURNING id"
    )
}

fn keys(claims: &[Claim]) -> (String, String) {
    let ids = array(claims.iter().map(|claim| claim.id));
    let owners = array(claims.iter().map(|claim| hex(&claim.owner)));
    (ids, owners)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

/// A PostgreSQL array of values that need no quotes.
fn array(values: impl Iterator<Item = impl Display>) -> String {
    let values: Vec<_> = values.map(|value| value.to_string()).collect();
    format!("{{{}}}", values.join(","))
}
