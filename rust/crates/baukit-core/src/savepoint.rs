//! Transactions that one part of a program lends to another.

use sqlx::{Connection as _, Executor as _, PgConnection};

/// Fails when the transaction on `connection` can no longer commit what was written in it.
///
/// Call it before the commit when other code, such as a product's port, wrote on the connection.
/// That code may have hidden a database error or ended the transaction. PostgreSQL answers the
/// `COMMIT` of an aborted transaction with a rollback, and sqlx 0.9.1 reports success for it.
///
/// A `COMMIT` or `ROLLBACK` that was sent as SQL text stays unnoticed, because sqlx does not see it.
///
/// # Errors
///
/// [`sqlx::Error::Protocol`] when sqlx has ended the transaction, else the database error of an
/// aborted transaction or a lost connection.
pub async fn require_open_transaction(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    if !connection.is_in_transaction() {
        return Err(sqlx::Error::Protocol(
            "the transaction ended before its commit".to_owned(),
        ));
    }
    connection.execute("SELECT 1").await.map(drop)
}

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
