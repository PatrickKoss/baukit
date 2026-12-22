use sqlx::{Executor as _, PgConnection, Postgres, pool::PoolConnection};
use tokio::runtime::Handle;
use tracing::Instrument as _;

/// A transaction that can give its connection up.
///
/// `sqlx::Transaction` returns the connection of a dropped transaction to the pool once PostgreSQL
/// answered the rollback. It waits without a limit, and until then the pool counts the connection.
/// This type sends the statements itself, so that it keeps the connection and can close it.
pub(super) struct PooledTransaction {
    /// `None` once the transaction ended.
    connection: Option<PoolConnection<Postgres>>,
    closes: bool,
}

impl PooledTransaction {
    pub(super) const fn new(connection: PoolConnection<Postgres>) -> Self {
        Self {
            connection: Some(connection),
            closes: false,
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

    /// Whether a drop closes the connection, which frees its place in the pool at once.
    pub(super) const fn close_unless_committed(&mut self, closes: bool) {
        self.closes = closes;
    }

    pub(super) async fn commit(self) -> Result<(), sqlx::Error> {
        self.end("COMMIT").await
    }

    pub(super) async fn roll_back(self) -> Result<(), sqlx::Error> {
        self.end("ROLLBACK").await
    }

    async fn end(mut self, statement: &'static str) -> Result<(), sqlx::Error> {
        self.connection()?.execute(statement).await?;
        self.connection = None;
        Ok(())
    }
}

impl Drop for PooledTransaction {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        match Handle::try_current() {
            Ok(runtime) if !self.closes => {
                runtime.spawn(roll_back(connection).in_current_span());
            }
            _ => drop(connection.detach()),
        }
    }
}

async fn roll_back(mut connection: PoolConnection<Postgres>) {
    if let Err(error) = connection.execute("ROLLBACK").await {
        tracing::debug!(%error, "closing a connection that could not roll back");
        drop(connection.detach());
    }
}
