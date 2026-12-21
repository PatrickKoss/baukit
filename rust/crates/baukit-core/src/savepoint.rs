//! Transactions that one part of a program lends to another.

use sqlx::{Connection as _, Executor as _, PgConnection, error::DatabaseError};

/// The text of the [`sqlx::Error::Protocol`] that reports a transaction ended by code it was lent to.
///
/// It holds no value of a row, so a log may show it.
pub const TRANSACTION_ENDED: &str = "the transaction ended before its commit";

/// Begins a transaction and lends it, in one round trip. Pass it to [`sqlx::Pool::begin_with`].
///
/// [`lend_transaction`] does the same for a transaction that is open already.
pub const BEGIN_LENT: &str = "BEGIN; SAVEPOINT baukit_lent";

const NO_TRANSACTION: &str = "25P01";
const NO_SAVEPOINT: &str = "3B001";

/// Marks the open transaction on `connection` before other code, such as a product's port, gets it.
///
/// The marker is a savepoint. It disappears with its transaction, so [`take_back_transaction`] and
/// [`require_lent_transaction`] notice a `COMMIT` or `ROLLBACK` that was sent as SQL text, also when
/// a new `BEGIN` followed. End every lending with [`take_back_transaction`]. Then code that was lent
/// a transaction can lend it on.
///
/// The code that got the transaction runs inside that savepoint. PostgreSQL refuses
/// `pg_export_snapshot()` there, and `SET TRANSACTION READ ONLY` ends with the savepoint. A
/// `RELEASE SAVEPOINT baukit_lent` without an own savepoint of that name makes the check fail.
///
/// # Errors
///
/// The database error, also when the connection has no open transaction or an aborted one.
pub async fn lend_transaction(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    connection.execute("SAVEPOINT baukit_lent").await.map(drop)
}

/// Fails when the transaction that was lent is gone, was replaced by another one or is aborted.
///
/// Call it after the code that got the transaction and before the next write or the commit.
/// PostgreSQL answers the `COMMIT` of an aborted transaction with a rollback, and sqlx 0.9.1 reports
/// success for it. The error does not name the code, so log its name where you call this.
///
/// The transaction is over after an error, so drop it and write nothing more on it. When
/// sqlx no longer counts a transaction on the connection, this function sends a `ROLLBACK`, which
/// ends one that the code began as SQL text. What that code committed, or wrote outside a
/// transaction, stays stored. No check runs when you skip this call because the code returned an
/// error, and such a transaction can then stay open on the connection.
///
/// # Errors
///
/// [`sqlx::Error::Protocol`] with [`TRANSACTION_ENDED`] when the transaction is gone or replaced,
/// else the database error of an aborted transaction or a lost connection.
pub async fn take_back_transaction(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    check(connection, "RELEASE SAVEPOINT baukit_lent").await
}

/// [`take_back_transaction`] that lends the transaction again, for the next call, in the same round
/// trip.
///
/// # Errors
///
/// As [`take_back_transaction`].
pub async fn require_lent_transaction(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    check(
        connection,
        "RELEASE SAVEPOINT baukit_lent; SAVEPOINT baukit_lent",
    )
    .await
}

/// Fails when the transaction on `connection` can no longer commit what other code wrote in it.
///
/// It is for a transaction that nobody marked with [`lend_transaction`] before that code ran. It
/// notices a hidden database error and an end through sqlx. A `COMMIT` or `ROLLBACK` that was sent as
/// SQL text stays unnoticed, because sqlx does not see it.
///
/// # Errors
///
/// As [`take_back_transaction`].
pub async fn require_open_transaction(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    if connection.is_in_transaction() {
        connection.execute("SELECT 1").await.map(drop)
    } else {
        Err(ended(connection).await)
    }
}

async fn check(connection: &mut PgConnection, statement: &'static str) -> Result<(), sqlx::Error> {
    let Err(error) = connection.execute(statement).await else {
        return Ok(());
    };
    let code = error.as_database_error().and_then(DatabaseError::code);
    match code.as_deref() {
        Some(NO_TRANSACTION | NO_SAVEPOINT) => Err(ended(connection).await),
        _ => Err(error),
    }
}

/// sqlx rolls back what it counts when the caller drops its transaction. It would leave any other
/// transaction open on the connection, also in the pool.
async fn ended(connection: &mut PgConnection) -> sqlx::Error {
    if !connection.is_in_transaction() {
        let _lost_with_its_connection = connection.execute("ROLLBACK").await;
    }
    sqlx::Error::Protocol(TRANSACTION_ENDED.to_owned())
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
