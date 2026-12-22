use std::{sync::Arc, time::Duration};

use sqlx::{Connection as _, Executor as _, PgConnection, Postgres, pool::PoolConnection};
use tokio::{runtime::Handle, sync::OwnedSemaphorePermit};
use tracing::{Instrument as _, Span};

/// How long a connection without an answer counts as one the database still works on. A backend
/// that hangs or whose network is gone may stay for longer, and nothing tells.
const SILENT_BACKEND: Duration = Duration::from_mins(15);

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
    /// A drop returns the connection to the pool once the database answered the rollback.
    pub(super) const fn new(connection: PoolConnection<Postgres>) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::RollBack,
        }
    }

    /// A drop closes the connection, for a transaction that the database may not have begun.
    pub(super) const fn closed_on_drop(connection: PoolConnection<Postgres>) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::Close,
        }
    }

    /// From now on a drop leaves the `backend` taken until the database is done with the
    /// connection, or was `silent` for that long.
    pub(super) fn count_after_drop(&mut self, backend: Backend, silent: Duration) {
        self.on_drop = OnDrop::CloseAfterAnswer(backend, silent);
    }

    /// A drop frees the connection's place in the pool at once. The `backend` counts it until the
    /// database is done with it.
    pub(super) const fn given_up_on_drop(
        connection: PoolConnection<Postgres>,
        backend: Backend,
    ) -> Self {
        Self {
            connection: Some(connection),
            on_drop: OnDrop::CloseAfterAnswer(backend, SILENT_BACKEND),
        }
    }

    pub(super) async fn begin(&mut self) -> Result<(), sqlx::Error> {
        self.connection()?.execute("BEGIN").await.map(drop)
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
        self.connection()?.execute(statement).await?;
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
    if tokio::time::timeout(silent, connection.ping())
        .await
        .is_err()
    {
        tracing::warn!("the database never answered on a connection that a session gave up");
    }
    drop((connection, backend));
}

async fn roll_back(mut connection: PoolConnection<Postgres>) {
    if let Err(error) = connection.execute("ROLLBACK").await {
        tracing::debug!(%error, "closing a connection that could not roll back");
        drop(connection.detach());
    }
}
