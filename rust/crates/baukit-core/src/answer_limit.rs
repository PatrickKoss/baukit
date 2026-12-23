//! How long background work waits for an answer of PostgreSQL.
//!
//! sqlx 0.9.1 waits without a limit and sets no TCP keepalive. When the network drops a connection
//! after the server got the statement, no error ever arrives, and a loop that waits for the answer
//! stands still until the process restarts. `statement_timeout` does not help, because the server's
//! error is lost too.

use std::{future::Future, io, time::Duration};

use sqlx::{PgConnection, PgPool, Postgres, pool::PoolConnection};
use tokio::time::timeout;

/// How long one statement, or one short transaction, may wait for its answers.
///
/// It is 6 seconds more than the default `statement_timeout` of a request, so a slow statement ends
/// with the error of the server.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(35);

/// Runs `work` for at most `limit`.
///
/// The server may have done the work whose answer is missing, a `COMMIT` too. Use it only where the
/// next run may repeat the work. Limit each statement or short transaction, not a pass of many.
///
/// Dropping a query leaves it in flight on its connection. With a connection of [`on_connection`]
/// the place in the pool is free soon after. Any other connection keeps its place until the pool
/// gives up on it: `baukit_ops::postgres_pool` waits for `statement_timeout` plus 5 seconds, and a
/// pool without such a rule waits for as long as the connection stays silent.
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

/// Runs `work` on a connection of `pool` that goes back only after `Ok`.
///
/// After an error, and when a caller drops the future, the connection closes and its place is free
/// after at most 5 seconds, also when the network is gone. The server may still work on the last
/// statement by then, so for that time it can have more connections than the pool's maximum.
///
/// It sets no limit itself. Put [`answered`] around each statement in `work`. For a single
/// statement or a short transaction use [`answered_on`].
///
/// # Errors
///
/// The error of `work`, or of the pool when it has no connection within its `acquire_timeout`.
pub async fn on_connection<T, E: From<sqlx::Error>>(
    pool: &PgPool,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    let mut lent = Lent {
        connection: pool.acquire().await?,
        answered: false,
    };
    let value = work(&mut lent.connection).await?;
    lent.answered = true;
    Ok(value)
}

/// [`on_connection`] with [`answered`] around all of `work`, for one statement or a short transaction.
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
/// As [`answered`] and [`on_connection`].
pub async fn answered_on<T, E: From<sqlx::Error>>(
    pool: &PgPool,
    limit: Duration,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    on_connection(pool, async |connection| {
        answered(limit, work(connection)).await
    })
    .await
}

struct Lent {
    connection: PoolConnection<Postgres>,
    answered: bool,
}

impl Drop for Lent {
    fn drop(&mut self) {
        if !self.answered {
            self.connection.close_on_drop();
        }
    }
}
