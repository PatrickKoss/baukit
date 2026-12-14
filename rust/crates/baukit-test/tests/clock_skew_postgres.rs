//! The skew check against PostgreSQL's own clock.
#![cfg(feature = "sqlx-postgres")]
use std::error::Error;

use baukit_core::clock::Clock;
use baukit_test::{CLOCK_SKEW, SkewedClock, check_clock_skew};
use jiff_sqlx::ToSqlx;
use sqlx::PgPool;

const REQUEUE_AT_DATABASE_TIME: &str =
    "UPDATE queue SET run_after = now() WHERE $1::timestamptz IS NOT NULL";
const REQUEUE_AT_APP_TIME: &str = "UPDATE queue SET run_after = $1";

async fn requeue_then_claim(
    pool: &PgPool,
    requeue: &'static str,
    clock: SkewedClock,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(requeue)
        .bind(clock.now().to_sqlx())
        .execute(pool)
        .await?;
    let due: i64 = sqlx::query_scalar("SELECT count(*) FROM queue WHERE run_after <= $1")
        .bind(clock.now().to_sqlx())
        .fetch_one(pool)
        .await?;
    if due == 1 {
        Ok(())
    } else {
        Err("the requeued job is not due yet".into())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_requeue_at_the_database_time_is_not_due_for_a_worker_behind()
-> Result<(), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql("CREATE TABLE queue (run_after timestamptz); INSERT INTO queue VALUES (now())")
        .execute(&pool)
        .await?;

    let failure = check_clock_skew(async |clock| {
        requeue_then_claim(&pool, REQUEUE_AT_DATABASE_TIME, clock).await
    })
    .await
    .expect_err("the database and the worker read different clocks");
    assert_eq!(failure.skew, -CLOCK_SKEW);

    check_clock_skew(async |clock| requeue_then_claim(&pool, REQUEUE_AT_APP_TIME, clock).await)
        .await?;
    Ok(())
}
