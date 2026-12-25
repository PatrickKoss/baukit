#![cfg(test)]
//! Two calls that change several of the same jobs both finish, in whatever order PostgreSQL finds the rows.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{CancellationOutcome, PostgresJobStore};
use jiff::Timestamp;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

const BATCH: &str = "lock.batch";
const PREFIX: &str = "connection:1:";
/// Rows of another type, so that the planner reads the whole table for a join with a few ids.
const OTHER_JOBS: i32 = 500;
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);

const IDS: [Uuid; 3] = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
const HELD: Uuid = IDS[1];

/// Finds the rows through an index, so in the order of their ids and keys.
const BY_INDEX: [(&str, &str); 4] = [
    ("enable_seqscan", "off"),
    ("enable_bitmapscan", "off"),
    ("enable_hashjoin", "off"),
    ("enable_mergejoin", "off"),
];
/// Finds the rows in the order they lie in the table, which is the reverse one here.
const BY_TABLE: [(&str, &str); 4] = [
    ("enable_indexscan", "off"),
    ("enable_bitmapscan", "off"),
    ("enable_nestloop", "off"),
    ("enable_mergejoin", "off"),
];

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_cancellations_of_one_key_prefix_do_not_deadlock() -> Result<(), Box<dyn Error>> {
    let database = Database::with_jobs("pending").await?;
    let held = database.hold(HELD).await?;
    let first = tokio::spawn(cancel_prefix(database.pool(BY_TABLE).await?));
    database.wait_for_lock_waits(1).await?;
    let second = tokio::spawn(cancel_prefix(database.pool(BY_INDEX).await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    let cancelled = first.await??.cancelled_pending + second.await??.cancelled_pending;
    assert_eq!(cancelled, 3);
    assert_eq!(database.with_status("cancelled").await?, IDS);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_requeues_of_the_same_failed_jobs_do_not_deadlock() -> Result<(), Box<dyn Error>> {
    let database = Database::with_jobs("failed").await?;
    assert_eq!(requeue_twice(&database).await?, IDS);
    assert_eq!(database.with_status("pending").await?, IDS);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_requeues_of_failed_jobs_with_one_dedupe_key_requeue_only_the_newest()
-> Result<(), Box<dyn Error>> {
    let database = Database::with_jobs("failed").await?;
    sqlx::query("UPDATE job_outbox SET dedupe_key = 'one', updated_at = updated_at + CASE WHEN id = $1 THEN interval '1 minute' ELSE interval '0' END WHERE job_type = $2")
        .bind(HELD)
        .bind(BATCH)
        .execute(&database.observer)
        .await?;
    assert_eq!(requeue_twice(&database).await?, [HELD]);
    assert_eq!(database.with_status("pending").await?, [HELD]);
    Ok(())
}

/// Products and other crates delete the jobs of an account in the order of their ids. They don't take the
/// lock of the job type that keeps two requeues apart.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_requeue_and_a_deletion_of_the_same_jobs_do_not_deadlock() -> Result<(), Box<dyn Error>> {
    let database = Database::with_jobs("failed").await?;
    let held = database.hold(HELD).await?;
    let requeue = tokio::spawn(requeue(database.pool(BY_TABLE).await?));
    database.wait_for_lock_waits(1).await?;
    let deletion = tokio::spawn(delete_in_order(database.pool(BY_INDEX).await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    assert_eq!(requeue.await??.len(), IDS.len());
    deletion.await??;
    assert!(database.with_status("pending").await?.is_empty());
    assert!(database.with_status("failed").await?.is_empty());
    Ok(())
}

/// Runs two overlapping calls and returns the ids that they requeued, in order.
async fn requeue_twice(database: &Database) -> Result<Vec<Uuid>, Box<dyn Error>> {
    let held = database.hold(HELD).await?;
    let first = tokio::spawn(requeue(database.pool(BY_TABLE).await?));
    database.wait_for_lock_waits(1).await?;
    let second = tokio::spawn(requeue(database.pool(BY_INDEX).await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    let mut requeued = first.await??;
    requeued.extend(second.await??);
    requeued.sort_unstable();
    Ok(requeued)
}

async fn requeue(pool: PgPool) -> Result<Vec<Uuid>, baukit_jobs::StoreError> {
    PostgresJobStore::new(pool)
        .requeue_failed(BATCH, &IDS)
        .await
}

async fn delete_in_order(pool: PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM job_outbox WHERE id = ANY(ARRAY(SELECT id FROM job_outbox WHERE id = ANY($1) ORDER BY id FOR UPDATE))")
        .bind(IDS)
        .execute(&pool)
        .await
        .map(drop)
}

async fn cancel_prefix(pool: PgPool) -> Result<CancellationOutcome, baukit_jobs::StoreError> {
    let mut transaction = pool.begin().await?;
    let outcome = PostgresJobStore::new(pool.clone())
        .request_cancellation_by_key_prefix_in_transaction(
            &mut transaction,
            BATCH,
            PREFIX,
            Timestamp::now(),
        )
        .await?;
    transaction.commit().await?;
    Ok(outcome)
}

struct Database {
    container: baukit_test::PostgresTestContainer,
    observer: PgPool,
}

impl Database {
    /// [`IDS`] with `status`, stored in the reverse order of their ids and keys.
    async fn with_jobs(status: &str) -> Result<Self, Box<dyn Error>> {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let observer = PgPool::connect(container.connection_url()).await?;
        for (position, id) in IDS.iter().enumerate().rev() {
            sqlx::query("INSERT INTO job_outbox (id, job_type, payload, status, failure_reason, max_attempts, idempotency_key) VALUES ($1, $2, '{}', $3, CASE WHEN $3 = 'failed' THEN 'permanent' END, 3, $4)")
                .bind(id)
                .bind(BATCH)
                .bind(status)
                .bind(format!("{PREFIX}{position}"))
                .execute(&observer)
                .await?;
        }
        sqlx::query("INSERT INTO job_outbox (id, job_type, payload, status, failure_reason, max_attempts) SELECT gen_random_uuid(), 'lock.other', '{}', $1, CASE WHEN $1 = 'failed' THEN 'permanent' END, 3 FROM generate_series(1, $2)")
            .bind(status)
            .bind(OTHER_JOBS)
            .execute(&observer)
            .await?;
        sqlx::query("ANALYZE job_outbox").execute(&observer).await?;
        Ok(Self {
            container,
            observer,
        })
    }

    async fn pool(
        &self,
        settings: [(&'static str, &'static str); 4],
    ) -> Result<PgPool, sqlx::Error> {
        let options = self
            .container
            .connection_url()
            .parse::<PgConnectOptions>()?
            .options(settings);
        PgPoolOptions::new().connect_with(options).await
    }

    async fn hold(
        &self,
        id: Uuid,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
        let mut transaction = self.observer.begin().await?;
        sqlx::query("SELECT id FROM job_outbox WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }

    async fn wait_for_lock_waits(&self, expected: i64) -> Result<(), Box<dyn Error>> {
        tokio::time::timeout(LOCK_WAIT_LIMIT, async {
            while sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
                .fetch_one(&self.observer)
                .await?
                < expected
            {
                tokio::time::sleep(POLL).await;
            }
            Ok::<(), sqlx::Error>(())
        })
        .await??;
        Ok(())
    }

    async fn with_status(&self, status: &str) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT id FROM job_outbox WHERE job_type = $1 AND status = $2 ORDER BY id",
        )
        .bind(BATCH)
        .bind(status)
        .fetch_all(&self.observer)
        .await
    }
}
