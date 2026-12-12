#![cfg(test)]
use std::{error::Error, path::PathBuf};

use baukit_jobs::{NewJob, PostgresJobStore};
use serde_json::{Value, json};
use sqlx::PgPool;

const REPORT_EXPORT: &str = "report.export";

async fn request_export(
    pool: &PgPool,
    owner_id: &str,
    report_id: i64,
) -> Result<bool, Box<dyn Error>> {
    let mut transaction = pool.begin().await?;
    let report: Option<i64> =
        sqlx::query_scalar("SELECT id FROM reports WHERE owner_id = $1 AND id = $2 FOR SHARE")
            .bind(owner_id)
            .bind(report_id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some(report_id) = report else {
        return Ok(false);
    };
    let payload = json!({ "owner_id": owner_id, "report_id": report_id });
    PostgresJobStore::new(pool.clone())
        .enqueue_in_transaction(&mut transaction, NewJob::new(REPORT_EXPORT, payload, 3))
        .await?;
    transaction.commit().await?;
    Ok(true)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_payload_never_names_a_row_of_another_owner() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE reports (id bigint PRIMARY KEY, owner_id text NOT NULL); \
         INSERT INTO reports VALUES (1, 'alice'), (2, 'bob')",
    )
    .execute(&pool)
    .await?;

    assert!(!request_export(&pool, "bob", 1).await?, "a foreign report");
    assert!(!request_export(&pool, "bob", 3).await?, "a missing report");
    assert_eq!(payloads(&pool).await?, Vec::<Value>::new());

    assert!(request_export(&pool, "bob", 2).await?);
    assert_eq!(
        payloads(&pool).await?,
        [json!({ "owner_id": "bob", "report_id": 2 })]
    );
    Ok(())
}

async fn payloads(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT payload FROM job_outbox")
        .fetch_all(pool)
        .await
}
