#![cfg(all(test, not(feature = "trace-validation")))]
//! D5: a release build never creates or writes `baukit_trace_events`. The
//! table has no migration; only trace builds create it.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore};
use jiff::Timestamp;
use serde_json::json;
use sqlx::PgPool;

const KIND: &str = "release.trace";
const LEASE: Duration = Duration::from_secs(30);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_release_build_leaves_no_trace_table() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    for _ in 0..3 {
        store.enqueue(NewJob::new(KIND, json!({}), 3)).await?;
    }
    let now = Timestamp::now();
    let first = store
        .claim("w1", &[KIND], now, LEASE)
        .await?
        .ok_or("no job")?;
    store.complete(&JobLease::of(&first, "w1"), now).await?;
    let second = store
        .claim("w1", &[KIND], now, LEASE)
        .await?
        .ok_or("no job")?;
    store
        .record_failure(&JobLease::of(&second, "w1"), false, now, "boom", now)
        .await?;
    let third = store
        .claim("w1", &[KIND], now, LEASE)
        .await?
        .ok_or("no job")?;
    store.request_cancellation(third.id, now).await?;
    store.cancel(&JobLease::of(&third, "w1"), now).await?;

    let table: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('baukit_trace_events')::text")
            .fetch_one(&pool)
            .await?;
    assert_eq!(table, None);
    pool.close().await;
    drop(fixture);
    Ok(())
}
