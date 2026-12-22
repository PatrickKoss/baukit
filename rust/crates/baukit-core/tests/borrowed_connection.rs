//! What a statement without an answer costs the pool.
use std::time::Duration;

use baukit_core::borrowed_connection::BorrowedConnection;
use sqlx::{PgConnection, postgres::PgPoolOptions};

use crate::savepoint::{TestResult, notes};

async fn backend(connection: &mut PgConnection) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(connection)
        .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_an_unanswered_statement_costs_the_connection() -> TestResult {
    let (database, _) = notes().await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(20))
        .connect(database.connection_url())
        .await?;
    let mut connection = BorrowedConnection::acquire(&pool).await?;
    let first = backend(&mut connection).await?;
    connection.answered();
    let mut connection = BorrowedConnection::acquire(&pool).await?;
    assert_eq!(backend(&mut connection).await?, first);

    let slow = async move {
        sqlx::query("SELECT pg_sleep(120)")
            .execute(&mut *connection)
            .await
    };
    let unanswered = tokio::time::timeout(Duration::from_millis(500), slow).await;
    assert!(unanswered.is_err());

    let mut connection = BorrowedConnection::acquire(&pool).await?;
    assert_ne!(backend(&mut connection).await?, first);
    connection.answered();
    Ok(())
}
