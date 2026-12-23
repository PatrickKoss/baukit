//! How long background work waits for an answer of PostgreSQL.
//!
//! sqlx 0.9.1 waits without a limit and sets no TCP keepalive. When the network drops a connection
//! after the server got the statement, no error ever arrives, and a loop that waits for the answer
//! stands still until the process restarts. `statement_timeout` does not help, because the server's
//! error is lost too.

use std::{future::Future, io, time::Duration};

use sqlx::{
    AssertSqlSafe, Connection as _, PgConnection, PgPool, Postgres, Transaction,
    pool::PoolConnection,
};
use tokio::{runtime::Handle, time::timeout};

/// How long one statement, or one short transaction, may wait for its answers.
///
/// It is 6 seconds more than the default `statement_timeout` of a request.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(35);

/// The server ends a statement at most this long before the caller stops waiting.
const SERVER_LEAD: Duration = Duration::from_secs(5);

/// Runs `work` for at most `limit`.
///
/// The server may have done the work whose answer is missing, a `COMMIT` too. Use it only where the
/// next run may repeat the work. Limit each statement or short transaction, not a pass of many.
///
/// It does not end the statement on the server, and the connection keeps its place in the pool until
/// the pool gives up on it: `baukit_ops::postgres_pool` waits for `statement_timeout` plus 5 seconds,
/// and a pool without such a rule waits for as long as the connection stays silent. [`answered_on`]
/// and [`in_transaction`] do both.
///
/// # Errors
///
/// The error of `work`, or [`sqlx::Error::Io`] with [`io::ErrorKind::TimedOut`] after `limit`.
pub async fn answered<T, E: From<sqlx::Error>>(
    limit: Duration,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(sqlx::Error::from(io::Error::from(io::ErrorKind::TimedOut)).into()))
}

/// Runs `work` as one short transaction for at most `limit`, its `BEGIN` and `COMMIT` included.
///
/// PostgreSQL ends a statement of `work` itself shortly before `limit`: 5 seconds before, or a fifth
/// of a limit under 25 seconds. The caller then gets the error of the server, and the transaction
/// rolls back. A shorter `statement_timeout` of the connection stays.
///
/// After an error, and when a caller drops the future, the connection keeps its place in the pool
/// until the server has answered, so dropped calls never put more statements on the server than the
/// pool has places. When no answer comes, the place is free after another `limit` and the 5 seconds
/// that sqlx takes to close a connection. Closing the pool does not wait for that.
///
/// PostgreSQL does not apply `statement_timeout` to a `COMMIT`. One that takes longer than `limit`
/// returns [`io::ErrorKind::TimedOut`] and may still succeed.
///
/// ```no_run
/// use baukit_core::answer_limit::{ANSWER_LIMIT, answered_on};
/// # async fn sweep(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
/// let expired = sqlx::query("DELETE FROM drafts WHERE expires_at < now()");
/// let deleted = answered_on(pool, ANSWER_LIMIT, async |connection| {
///     expired.execute(connection).await
/// })
/// .await?;
/// # Ok(deleted.rows_affected())
/// # }
/// ```
///
/// # Errors
///
/// As [`answered`], or the error of the pool when it has no connection within its `acquire_timeout`.
pub async fn answered_on<T, E: From<sqlx::Error>>(
    pool: &PgPool,
    limit: Duration,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    lend(pool, limit, async |connection| {
        answered(limit, async {
            let mut transaction = begin(connection, limit).await?;
            let value = work(&mut transaction).await?;
            transaction.commit().await?;
            Ok(value)
        })
        .await
    })
    .await
}

/// [`answered_on`] for a transaction of many statements, with `limit` for each of them.
///
/// `BEGIN` and `COMMIT` have the limit already. Put [`answered`] with the same `limit` around each
/// statement in `work`. The transaction has no limit as a whole.
///
/// # Errors
///
/// As [`answered_on`].
pub async fn in_transaction<T, E: From<sqlx::Error>>(
    pool: &PgPool,
    limit: Duration,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    lend(pool, limit, async |connection| {
        let mut transaction = answered(limit, begin(connection, limit)).await?;
        let value = work(&mut transaction).await?;
        answered(limit, transaction.commit()).await?;
        Ok(value)
    })
    .await
}

async fn lend<T, E: From<sqlx::Error>>(
    pool: &PgPool,
    limit: Duration,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    let mut lent = Lent {
        pool: pool.clone(),
        connection: None,
        limit,
    };
    let connection = lent.connection.insert(pool.acquire().await?);
    let value = work(connection).await?;
    drop(lent.connection.take());
    Ok(value)
}

/// `BEGIN` and the limits of the server in one round trip.
///
/// A session that a cut leaves inside its transaction ends too, so its row locks do not outlive the
/// limit.
async fn begin(
    connection: &mut PgConnection,
    limit: Duration,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let server_limit = limit.saturating_sub(SERVER_LEAD.min(limit / 5));
    let milliseconds = i32::try_from(server_limit.as_millis())
        .unwrap_or(i32::MAX)
        .max(1);
    connection
        .begin_with(AssertSqlSafe(format!(
            "BEGIN; SELECT set_config(name, (extract(epoch FROM least(\
             nullif(current_setting(name)::interval, '0'), '{milliseconds}ms')) * 1000)::bigint::text, true) \
             FROM unnest(ARRAY['statement_timeout', 'idle_in_transaction_session_timeout']) AS name"
        )))
        .await
}

struct Lent {
    pool: PgPool,
    connection: Option<PoolConnection<Postgres>>,
    limit: Duration,
}

impl Drop for Lent {
    fn drop(&mut self) {
        let Some(mut connection) = self.connection.take() else {
            return;
        };
        match Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(give_back(self.pool.clone(), connection, self.limit));
            }
            Err(_) => connection.close_on_drop(),
        }
    }
}

/// Holds the place until the server has answered everything it was sent.
async fn give_back(pool: PgPool, mut connection: PoolConnection<Postgres>, limit: Duration) {
    let usable = tokio::select! {
        () = pool.close_event() => false,
        flushed = timeout(limit, connection.flush()) => matches!(flushed, Ok(Ok(()))),
    };
    if !usable {
        connection.close_on_drop();
    }
}
