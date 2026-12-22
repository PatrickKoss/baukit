//! A pooled connection for statements that may never get an answer.

use std::ops::{Deref, DerefMut};

use sqlx::{PgConnection, PgPool, Postgres, pool::PoolConnection};

/// A pooled connection that closes when it is dropped before [`BorrowedConnection::answered`].
///
/// sqlx 0.9.1 pings a dropped connection before it returns to the pool, and waits for that answer
/// without a limit. A future that is dropped in the middle of a statement, for example by a timeout,
/// then costs the pool a place for as long as the statement runs, or until TCP gives up when the
/// network dropped the connection. This type gives the place back within 5 seconds.
///
/// PostgreSQL may still finish the statement. Begin no transaction that is still open at
/// [`BorrowedConnection::answered`].
#[derive(Debug)]
#[must_use = "a connection that is dropped before `answered` closes"]
pub struct BorrowedConnection {
    connection: PoolConnection<Postgres>,
    answered: bool,
}

impl BorrowedConnection {
    /// Waits for a connection of `pool`, for at most the pool's `acquire_timeout`.
    ///
    /// # Errors
    ///
    /// The error of [`sqlx::Pool::acquire`].
    pub async fn acquire(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self {
            connection: pool.acquire().await?,
            answered: false,
        })
    }

    /// Returns the connection to the pool. Call it once every statement ended, also with an error.
    pub fn answered(mut self) {
        self.answered = true;
    }
}

impl Deref for BorrowedConnection {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.connection
    }
}

impl DerefMut for BorrowedConnection {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.connection
    }
}

impl Drop for BorrowedConnection {
    fn drop(&mut self) {
        if !self.answered {
            self.connection.close_on_drop();
        }
    }
}
