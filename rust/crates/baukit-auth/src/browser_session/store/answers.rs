use std::{pin::pin, sync::Arc, time::Duration};

use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx as _};
use sqlx::{PgPool, Postgres, pool::PoolConnection};
use tokio::{task::JoinSet, time::timeout};
use tracing::Instrument as _;
use uuid::Uuid;

use super::{
    AnswerShare, Claim,
    pooled_transaction::{PooledTransaction, SILENT_BACKEND},
};

/// How long one round may wait for a connection, and then for the answer on it. The next round starts
/// at once after one that took that long, so an owner answers in less than two of them once the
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
    place: Place,
}

impl PostgresAnswers {
    pub(super) fn new(share: AnswerShare) -> Self {
        Self {
            share,
            kept: None,
            place: Place::default(),
        }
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
        let borrowed = borrow(&self.share, &mut self.place, pool, &answers);
        let answered = match kept {
            None => borrowed.await,
            Some(kept) => {
                let kept = send(PooledTransaction::closed_on_drop(kept), &answers);
                kept_or_borrowed(kept, borrowed).await
            }
        };
        let (connection, deleted) = answered?;
        self.place = Place::default();
        self.kept = self.share.keeps_connection.then_some(connection);
        Ok(deleted)
    }
}

/// Nobody knows whether the database sees the kept connection, so it is not counted.
async fn kept_or_borrowed(
    kept: impl Future<Output = Result<Answered, sqlx::Error>>,
    borrowed: impl Future<Output = Result<Answered, sqlx::Error>>,
) -> Result<Answered, sqlx::Error> {
    let mut kept = pin!(kept);
    match timeout(KEPT_LIMIT, &mut kept).await {
        Ok(Ok(answered)) => return Ok(answered),
        Ok(Err(_)) => return borrowed.await,
        Err(_) => {}
    }
    tokio::select! {
        Ok(answered) = kept => Ok(answered),
        borrowed = borrowed => borrowed,
    }
}

/// Without room among the backends it leaves the database alone.
async fn borrow(
    share: &AnswerShare,
    place: &mut Place,
    pool: &PgPool,
    answers: &Answers,
) -> Result<Answered, sqlx::Error> {
    let Ok(backend) = Arc::clone(&share.backends).try_acquire_owned() else {
        *place = Place::default();
        return Err(sqlx::Error::PoolTimedOut);
    };
    let connection = timeout(ANSWER_LIMIT, place.connection(pool))
        .await
        .unwrap_or(Err(sqlx::Error::PoolTimedOut))?;
    *place = Place::default();
    let backend = Arc::new(backend);
    let transaction = PooledTransaction::given_up_on_drop(connection, backend, SILENT_BACKEND);
    timeout(ANSWER_LIMIT, send(transaction, answers))
        .await
        .unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

/// A place in the queue of the pool, which stays over the rounds. Product queries that wait there
/// would overtake each new one.
#[derive(Default)]
struct Place(JoinSet<Result<PoolConnection<Postgres>, sqlx::Error>>);

impl Place {
    /// After a round without a connection it also asks anew. The place may have got a connection
    /// that is dead, or wait for a server that was away, and nothing tells.
    async fn connection(&mut self, pool: &PgPool) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        if self.0.is_empty() {
            let pool = pool.clone();
            let acquire = async move { pool.acquire().await };
            self.0.spawn(acquire.in_current_span());
            return self.arrived().await;
        }
        tokio::select! {
            arrived = self.arrived() => arrived,
            anew = pool.acquire() => anew,
        }
    }

    async fn arrived(&mut self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        let arrived = self.0.join_next().await;
        arrived
            .and_then(Result::ok)
            .unwrap_or(Err(sqlx::Error::WorkerCrashed))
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
