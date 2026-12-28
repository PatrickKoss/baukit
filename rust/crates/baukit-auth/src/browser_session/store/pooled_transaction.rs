use std::{io, sync::Arc, time::Duration};

use baukit_core::error_text::database_error_without_values;
use sqlx::{Connection as _, Executor as _, PgConnection, Postgres, pool::PoolConnection};
use tokio::{runtime::Handle, sync::OwnedSemaphorePermit, time::timeout};
use tracing::{Instrument as _, Span};

/// How long a connection without an answer counts as one the database still works on. A backend
/// that hangs or whose network is gone may stay for longer, and nothing tells.
pub(super) const SILENT_BACKEND: Duration = Duration::from_mins(15);

/// Begins a transaction that PostgreSQL ends once it waited 10 seconds for the next statement, or 20
/// for a lock. When the network swallowed the connection, nothing else frees the locks.
///
/// Connections that were waiting for the lock by then still get it one after the other. The second
/// limit counts from the start of each wait, so they give up together. It is longer than a refresh
/// with a slow IdP holds the lock. The settings end with the transaction.
pub(super) const BEGIN: &str = "BEGIN; SET LOCAL idle_in_transaction_session_timeout = '10s'; \
    SET LOCAL lock_timeout = '20s'";

/// How long a request waits for the answer to a statement, longer than PostgreSQL waits for a lock.
/// The network may have swallowed the connection, and nothing else tells before TCP gives up.
const STATEMENT_LIMIT: Duration = Duration::from_secs(25);
/// How long a dropped transaction may take to roll back before its connection closes.
const ROLLBACK_LIMIT: Duration = Duration::from_secs(5);

/// Waits for `statements` up to [`STATEMENT_LIMIT`]. Past it the outcome is unknown, and the
/// transaction has to end.
pub(super) async fn answered<T>(
    statements: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    timeout(STATEMENT_LIMIT, statements)
        .await
        .unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut).into()))
}

/// Counts a connection until the database is done with it, also after the pool forgot it.
pub(in crate::browser_session) type Backend = Arc<OwnedSemaphorePermit>;

/// A transaction that can give its connection up.
///
/// `sqlx::Transaction` returns the connection of a dropped transaction to the pool once PostgreSQL
/// answered the rollback. It waits without a limit, and until then the pool counts the connection.
/// This type sends the statements itself, so that it keeps the connection and can close it.
pub struct PooledTransaction {
    /// `None` once the transaction ended.
    connection: Option<PoolConnection<Postgres>>,
    on_drop: OnDrop,
}

/// What a drop does with the connection of an open transaction.
enum OnDrop {
    RollBack,
    Close,
    /// Closes it once the database answers, or after the limit. The backend counts it until then.
    CloseAfterAnswer(Backend, Duration),
}

impl PooledTransaction {
    /// A drop returns the connection to the pool once the database answered the rollback, and closes
    /// it when no answer comes in time.
    pub(super) const fn new(connection: PoolConnection<Postgres>) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::RollBack,
        }
    }

    /// A drop closes the connection, for one that may be dead.
    pub(super) const fn closed_on_drop(connection: PoolConnection<Postgres>) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::Close,
        }
    }

    /// A drop frees the connection's place in the pool at once. The `backend` counts it until the
    /// database is done with it, or was `silent` for that long.
    pub(super) const fn given_up_on_drop(
        connection: PoolConnection<Postgres>,
        backend: Backend,
        silent: Duration,
    ) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::CloseAfterAnswer(backend, silent),
        }
    }

    pub(super) async fn begin(&mut self) -> Result<(), sqlx::Error> {
        answered(self.connection()?.execute(BEGIN)).await.map(drop)
    }

    pub(super) fn connection(&mut self) -> Result<&mut PgConnection, sqlx::Error> {
        self.connection
            .as_deref_mut()
            .ok_or(sqlx::Error::PoolClosed)
    }

    pub(super) async fn commit(self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        self.end("COMMIT").await
    }

    pub(super) async fn roll_back(self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        self.end("ROLLBACK").await
    }

    async fn end(
        mut self,
        statement: &'static str,
    ) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        answered(self.connection()?.execute(statement)).await?;
        self.ended()
    }

    /// Gives the connection back after statements that ended the transaction themselves.
    pub(super) fn ended(mut self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        self.connection.take().ok_or(sqlx::Error::PoolClosed)
    }
}

impl Drop for PooledTransaction {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        let Ok(runtime) = Handle::try_current() else {
            drop(connection.detach());
            return;
        };
        match std::mem::replace(&mut self.on_drop, OnDrop::Close) {
            OnDrop::Close => drop(connection.detach()),
            OnDrop::CloseAfterAnswer(backend, silent) => {
                let closed = close_after_answer(connection.detach(), backend, silent);
                runtime.spawn(closed.instrument(Span::none()));
            }
            OnDrop::RollBack => {
                runtime.spawn(roll_back(connection).in_current_span());
            }
        }
    }
}

async fn close_after_answer(mut connection: PgConnection, backend: Backend, silent: Duration) {
    if timeout(silent, connection.ping()).await.is_err() {
        tracing::warn!("the database never answered on a connection that a session gave up");
    }
    drop((connection, backend));
}

async fn roll_back(mut connection: PoolConnection<Postgres>) {
    match timeout(ROLLBACK_LIMIT, connection.execute("ROLLBACK")).await {
        Ok(Ok(_)) => return,
        Ok(Err(error)) => {
            tracing::debug!(
                error = database_error_without_values(&error),
                "closing a connection that could not roll back"
            );
        }
        Err(_) => tracing::warn!("closing a connection that did not answer the rollback"),
    }
    drop(connection.detach());
}
