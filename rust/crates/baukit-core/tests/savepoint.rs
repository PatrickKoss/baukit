use std::{
    future::Future,
    pin::pin,
    task::{Context, Waker},
};

use baukit_core::savepoint::{Savepoint, require_open_transaction};
use baukit_test::{PostgresTestContainer, PostgresTestOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn notes() -> TestResult<(PostgresTestContainer, PgPool)> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql("CREATE TABLE notes (body text NOT NULL)")
        .execute(&pool)
        .await?;
    Ok((database, pool))
}

async fn write(connection: &mut PgConnection, body: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO notes (body) VALUES ($1)")
        .bind(body)
        .execute(connection)
        .await
        .map(drop)
}

async fn stored(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT body FROM notes ORDER BY body")
        .fetch_all(pool)
        .await
}

async fn hide_an_error(connection: &mut PgConnection) {
    let failed = sqlx::query("SELECT 1 / 0").execute(connection).await;
    assert!(failed.is_err());
}

/// Sends the first statement of `future` and drops it before the answer arrives.
fn poll_once_and_drop(future: impl Future) {
    let mut context = Context::from_waker(Waker::noop());
    assert!(pin!(future).poll(&mut context).is_pending());
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_savepoint_needs_an_open_transaction() -> TestResult {
    let (_database, pool) = notes().await?;
    let mut connection = pool.acquire().await?;
    assert!(Savepoint::open(&mut connection).await.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_undo_removes_only_the_writes_in_the_savepoint() -> TestResult {
    let (_database, pool) = notes().await?;
    let mut transaction = pool.begin().await?;
    write(&mut transaction, "before").await?;

    let mut savepoint = Savepoint::open(&mut transaction).await?;
    write(savepoint.connection(), "undone").await?;
    let failed = sqlx::query("SELECT 1 / 0")
        .execute(savepoint.connection())
        .await;
    assert!(savepoint.close(failed, |error| error).await.is_err());

    let mut savepoint = Savepoint::open(&mut transaction).await?;
    let kept = write(savepoint.connection(), "kept").await;
    savepoint.close(kept, |error| error).await?;
    write(&mut transaction, "later").await?;
    require_open_transaction(&mut transaction).await?;
    transaction.commit().await?;

    assert_eq!(stored(&pool).await?, ["before", "kept", "later"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn closing_after_a_hidden_error_fails() -> TestResult {
    let (_database, pool) = notes().await?;
    let mut transaction = pool.begin().await?;
    let mut savepoint = Savepoint::open(&mut transaction).await?;
    hide_an_error(savepoint.connection()).await;
    let closed: Result<(), sqlx::Error> = savepoint.close(Ok(()), |error| error).await;
    assert!(closed.is_err());
    assert!(write(&mut transaction, "late").await.is_err());
    transaction.rollback().await?;
    assert!(stored(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_dropped_open_leaves_later_writes_in_the_transaction() -> TestResult {
    let (_database, pool) = notes().await?;
    let mut transaction = pool.begin().await?;
    poll_once_and_drop(Savepoint::open(&mut transaction));
    write(&mut transaction, "late").await?;
    require_open_transaction(&mut transaction).await?;
    transaction.rollback().await?;
    assert!(stored(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_transaction_that_cannot_commit_is_not_open() -> TestResult {
    let (_database, pool) = notes().await?;

    let mut aborted = pool.begin().await?;
    hide_an_error(&mut aborted).await;
    let error = require_open_transaction(&mut aborted).await;
    assert!(matches!(error, Err(sqlx::Error::Database(_))), "{error:?}");
    aborted.rollback().await?;

    let mut ended = pool.begin().await?;
    poll_once_and_drop(PgConnection::begin(&mut ended));
    let error = require_open_transaction(&mut ended).await;
    assert!(matches!(error, Err(sqlx::Error::Protocol(_))), "{error:?}");
    Ok(())
}
