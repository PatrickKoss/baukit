//! A savepoint that cannot end the transaction around it.

use sqlx::{Executor as _, PgConnection};

/// A savepoint in the transaction of a connection.
///
/// `Transaction::begin` of sqlx 0.9.1 rolls back twice when its `SAVEPOINT` fails or its future is
/// dropped. The second rollback ends the caller's transaction, whose later writes then commit one
/// by one. This type sends the statements itself, so the caller's transaction stays the caller's.
///
/// Dropping it undoes nothing. The writes made so far then share the fate of the transaction.
#[derive(Debug)]
#[must_use = "close the savepoint with the result of the writes in it"]
pub struct Savepoint<'c>(&'c mut PgConnection);

impl<'c> Savepoint<'c> {
    /// Opens a savepoint.
    ///
    /// # Errors
    ///
    /// The database error, also when the connection has no open transaction or an aborted one.
    pub async fn open(connection: &'c mut PgConnection) -> Result<Self, sqlx::Error> {
        connection.execute("SAVEPOINT baukit_savepoint").await?;
        Ok(Self(connection))
    }

    /// The connection for the writes inside the savepoint.
    pub fn connection(&mut self) -> &mut PgConnection {
        self.0
    }

    /// Keeps the writes when `result` is `Ok` and undoes them when it is `Err`. After an undo the
    /// transaction accepts statements again.
    ///
    /// # Errors
    ///
    /// The error in `result`, or the database error of the statement that ends the savepoint. That
    /// one goes through `failed`.
    pub async fn close<T, E>(
        self,
        result: Result<T, E>,
        failed: impl FnOnce(sqlx::Error) -> E,
    ) -> Result<T, E> {
        let end = match result {
            Ok(_) => "RELEASE SAVEPOINT baukit_savepoint",
            Err(_) => "ROLLBACK TO SAVEPOINT baukit_savepoint; RELEASE SAVEPOINT baukit_savepoint",
        };
        let ended = self.0.execute(end).await;
        let value = result?;
        ended.map(|_| value).map_err(failed)
    }
}
