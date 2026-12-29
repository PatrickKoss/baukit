#![cfg(all(feature = "platform", feature = "postgres"))]

use baukit_suite::platform::{
    EntitlementCache, EntitlementSnapshot, EventContext, PLATFORM_MIGRATION_SQL, PlatformError,
    PlatformEvent, PlatformEventDecoder, PlatformEventHandler, PlatformInbox as _,
    PostgresEntitlementCache, PostgresPlatformInbox, ReceiptOutcome, Unprepared, purges,
};
use baukit_telemetry::testing::TraceCapture;
use baukit_test::PostgresTestOptions;
use jiff::Timestamp;
use sqlx::{Connection as _, PgPool, postgres::PgPoolOptions};

use std::{
    future::Future as _,
    pin::pin,
    task::{Context, Poll, Waker},
};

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

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn purges_deletes_only_receipts_older_than_thirty_days()
-> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPoolOptions::new()
        .connect(database.connection_url())
        .await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO platform_inbound_receipts(event_id, body_hash, received_at) VALUES
         ('expired', decode(repeat('00', 32), 'hex'), now() - interval '31 days'),
         ('recent', decode(repeat('11', 32), 'hex'), now() - interval '29 days');",
    )
    .execute(&pool)
    .await?;

    let list = purges(&pool);
    assert_eq!(
        list.tables().collect::<Vec<_>>(),
        ["platform_inbound_receipts"]
    );
    let batch = list.as_slice()[0]
        .batch(Timestamp::now())
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(batch.deleted, 1);

    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT event_id FROM platform_inbound_receipts")
            .fetch_all(&pool)
            .await?;
    assert_eq!(remaining, ["recent"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_entitlement_cache_retained_returns_expired_snapshots()
-> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPoolOptions::new()
        .connect(database.connection_url())
        .await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;

    let cache = PostgresEntitlementCache::without_accounts(pool);
    let snapshot = EntitlementSnapshot {
        subject: "suite|alice".to_owned(),
        product_id: "hebkit".to_owned(),
        tier: "pro".to_owned(),
        features: vec!["export".to_owned()],
        revision: 4,
        valid_until: 100,
        grace_until: Some(500),
    };
    cache.store(&snapshot).await?;

    assert_eq!(cache.get("suite|alice", "hebkit", 200).await?, None);
    assert_eq!(
        cache.retained("suite|alice", "hebkit").await?,
        Some(snapshot)
    );
    Ok(())
}

fn lines_of_the_hook(capture: &TraceCapture) -> Vec<serde_json::Value> {
    capture
        .log_lines()
        .into_iter()
        .filter(|line| line.to_string().contains("PlatformEventHandler::handle"))
        .collect()
}

/// Hides a database error from the inbox.
enum Swallows {
    Nothing,
    FailedStatement,
    FailedSavepoint,
    DroppedSavepoint,
    Sql(&'static str),
}

impl PlatformEventHandler for Swallows {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        _: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        let connection = context.postgres().ok_or(PlatformError::Unavailable)?;
        if matches!(self, Self::FailedStatement | Self::FailedSavepoint) {
            let failed = sqlx::query("SELECT 1 / 0").execute(&mut *connection).await;
            assert!(failed.is_err());
        }
        if matches!(self, Self::FailedSavepoint) {
            assert!(connection.begin().await.is_err());
        }
        if matches!(self, Self::DroppedSavepoint) {
            let mut context = Context::from_waker(Waker::noop());
            while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
                assert!(answered.is_ok());
            }
        }
        if let Self::Sql(sql) = self {
            sqlx::raw_sql(*sql)
                .execute(connection)
                .await
                .map_err(|_| PlatformError::Unavailable)?;
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_whose_transaction_was_lost_is_not_acknowledged()
-> Result<(), Box<dyn std::error::Error>> {
    let database = PostgresTestOptions::new().start().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let now = Timestamp::now();
    let body = serde_json::to_vec(&serde_json::json!({
        "eventId": "swallowed",
        "type": "hub.entitlements.changed",
        "userId": "user",
        "occurredAt": format!("{now:.0}"),
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": {"suiteSubject": "user", "product": "app", "revision": 1},
    }))?;
    let event = PlatformEventDecoder::new("hub".to_owned(), None)?.decode(&body, now)?;
    let inbox = PostgresPlatformInbox::new(pool);
    for handler in [
        Swallows::FailedStatement,
        Swallows::FailedSavepoint,
        Swallows::DroppedSavepoint,
        Swallows::Sql("ROLLBACK"),
        Swallows::Sql("ROLLBACK; BEGIN"),
    ] {
        let capture = TraceCapture::install();
        assert_eq!(
            inbox.receive(&event, [7; 32], &handler).await,
            Err(PlatformError::Unavailable)
        );
        let warnings = lines_of_the_hook(&capture);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }
    assert_eq!(
        inbox.receive(&event, [7; 32], &Swallows::Nothing).await,
        Ok(ReceiptOutcome::Applied)
    );
    Ok(())
}
