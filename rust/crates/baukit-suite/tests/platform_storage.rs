#![cfg(all(feature = "platform", feature = "postgres"))]

use baukit_suite::platform::{PLATFORM_MIGRATION_SQL, PlatformError, PostgresPlatformInbox};
use baukit_telemetry::testing::TraceCapture;
use baukit_test::PostgresTestOptions;
use jiff::Timestamp;
use sqlx::{PgPool, postgres::PgPoolOptions};

const FAILURE: &str = "platform storage failed";

async fn purge(pool: &PgPool) -> Result<u64, PlatformError> {
    PostgresPlatformInbox::new(pool.clone())
        .purge_received_before(Timestamp::now(), 10)
        .await
}

fn logged_error(capture: &TraceCapture) -> Option<String> {
    let line = capture.log_line(FAILURE)?;
    Some(line.get("error")?.as_str()?.to_owned())
}

#[tokio::test]
async fn a_failed_query_logs_the_database_error() -> Result<(), sqlx::Error> {
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    pool.close().await;
    let capture = TraceCapture::install();
    assert_eq!(purge(&pool).await, Err(PlatformError::Unavailable));
    assert_eq!(
        logged_error(&capture),
        Some(sqlx::Error::PoolClosed.to_string())
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_purge_runs_with_the_rights_the_readme_names() -> Result<(), Box<dyn std::error::Error>>
{
    let database = PostgresTestOptions::new()
        .with_own_container()
        .start()
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(database.connection_url())
        .await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO platform_inbound_receipts(event_id, body_hash, received_at)
         VALUES ('old', decode(repeat('00', 32), 'hex'), now() - interval '40 days');
         CREATE ROLE receipt_runtime;
         GRANT SELECT, INSERT, DELETE ON platform_inbound_receipts TO receipt_runtime;
         SET ROLE receipt_runtime;",
    )
    .execute(&pool)
    .await?;

    let capture = TraceCapture::install();
    assert_eq!(purge(&pool).await, Err(PlatformError::Unavailable));
    let error = logged_error(&capture).unwrap_or_default();
    assert!(error.contains("permission denied for table"), "{error}");

    sqlx::raw_sql(
        "RESET ROLE;
         GRANT UPDATE (received_at) ON platform_inbound_receipts TO receipt_runtime;
         SET ROLE receipt_runtime;",
    )
    .execute(&pool)
    .await?;
    assert_eq!(purge(&pool).await, Ok(1));
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_purge_keeps_its_limit_under_a_nested_loop() -> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let options = baukit_test::nested_loop_connect_options(database.connection_url())?;
    let pool = PgPoolOptions::new().connect_with(options).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO platform_inbound_receipts(event_id, body_hash, received_at)
         SELECT 'old-' || n, decode(repeat('00', 32), 'hex'), now() - interval '40 days'
         FROM generate_series(1, 3) AS n;",
    )
    .execute(&pool)
    .await?;
    let inbox = PostgresPlatformInbox::new(pool);
    for expected in [1, 1, 1, 0] {
        assert_eq!(
            inbox.purge_received_before(Timestamp::now(), 1).await,
            Ok(expected)
        );
    }
    Ok(())
}
