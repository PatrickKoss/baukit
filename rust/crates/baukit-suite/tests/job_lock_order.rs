//! An erasure or a cleanup that deletes several jobs finishes beside a call that changes the same ones.
use std::{error::Error, time::Duration};

use baukit_jobs::PostgresJobStore;
use baukit_suite::adapters::postgres::PostgresSuiteLinkStore;
use baukit_suite::domain::{SUITE_EVENTS_DELIVER_JOB_TYPE, SUITE_TERMINAL_JOB_RETENTION_DAYS};
use baukit_suite::ports::SuiteLinkStore;
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::{
    PgPool, Postgres, Transaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use uuid::Uuid;

use crate::ring;

type TestResult = Result<(), Box<dyn Error>>;

const LINK: Uuid = Uuid::from_u128(100);
const OWNER: Uuid = Uuid::from_u128(200);
const IDS: [Uuid; 3] = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
const HELD: Uuid = IDS[1];
const PREFIX: &str = "connection:1:";
/// Jobs of links that no test touches, so that the planner reads the whole table.
const OTHER_JOBS: i32 = 500;
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
/// Finds the jobs in the order they lie in the table, which is the reverse one here.
const BY_TABLE: [(&str, &str); 4] = [
    ("enable_indexscan", "off"),
    ("enable_bitmapscan", "off"),
    ("enable_nestloop", "off"),
    ("enable_mergejoin", "off"),
];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_and_a_requeue_of_the_same_jobs_do_not_deadlock() -> TestResult {
    let database = Database::with_jobs("failed", 0).await?;
    let held = database.hold().await?;
    let erasure = tokio::spawn(erase(database.by_table().await?));
    database.wait_for_lock_waits(1).await?;
    let requeue = tokio::spawn(requeue(database.by_table().await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    erasure.await??;
    requeue.await??;
    assert_eq!(database.remaining_jobs().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_and_a_cancellation_of_the_same_jobs_do_not_deadlock() -> TestResult {
    let database = Database::with_jobs("pending", 0).await?;
    let held = database.hold().await?;
    let erasure = tokio::spawn(erase(database.by_table().await?));
    database.wait_for_lock_waits(1).await?;
    let cancellation = tokio::spawn(cancel(database.by_table().await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    erasure.await??;
    cancellation.await??;
    assert_eq!(database.remaining_jobs().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cleanup_of_a_revoked_link_and_a_requeue_do_not_deadlock() -> TestResult {
    let database = Database::with_jobs("failed", 0).await?;
    sqlx::query("UPDATE suite_links SET status = 'revoked', revoked_at = now() - interval '40 days' WHERE id = $1")
        .bind(LINK)
        .execute(&database.pool)
        .await?;
    assert_cleanup_beside_a_requeue(&database).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cleanup_of_old_failed_jobs_and_a_requeue_do_not_deadlock() -> TestResult {
    let database = Database::with_jobs("failed", SUITE_TERMINAL_JOB_RETENTION_DAYS + 1).await?;
    assert_cleanup_beside_a_requeue(&database).await
}

async fn assert_cleanup_beside_a_requeue(database: &Database) -> TestResult {
    let held = database.hold().await?;
    let store = PostgresSuiteLinkStore::new(database.by_table().await?);
    let cleanup = tokio::spawn(async move { store.cleanup(Timestamp::now()).await });
    database.wait_for_lock_waits(1).await?;
    let requeue = tokio::spawn(requeue(database.by_table().await?));
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    cleanup.await??;
    requeue.await??;
    assert_eq!(database.remaining_jobs().await?, 0);
    Ok(())
}

async fn erase(pool: PgPool) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    PostgresSuiteLinkStore::new(pool.clone())
        .erase_owner(&mut transaction, OWNER)
        .await?;
    transaction.commit().await
}

async fn requeue(pool: PgPool) -> Result<Vec<Uuid>, baukit_jobs::StoreError> {
    PostgresJobStore::new(pool)
        .requeue_failed(SUITE_EVENTS_DELIVER_JOB_TYPE, &IDS)
        .await
}

async fn cancel(pool: PgPool) -> Result<(), baukit_jobs::StoreError> {
    let mut transaction = pool.begin().await?;
    PostgresJobStore::new(pool.clone())
        .request_cancellation_by_key_prefix_in_transaction(
            &mut transaction,
            SUITE_EVENTS_DELIVER_JOB_TYPE,
            PREFIX,
            Timestamp::now(),
        )
        .await?;
    transaction.commit().await?;
    Ok(())
}

struct Database {
    container: baukit_test::PostgresTestContainer,
    pool: PgPool,
}

impl Database {
    /// One link with [`IDS`] as its jobs, which ended `age_days` ago and lie in the reverse order.
    async fn with_jobs(status: &str, age_days: i64) -> Result<Self, Box<dyn Error>> {
        let container = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        migrate(&pool).await?;
        insert_link(&pool).await?;
        let ended = Timestamp::now() - SignedDuration::from_hours(24 * age_days);
        for (position, id) in IDS.iter().enumerate().rev() {
            sqlx::query("INSERT INTO job_outbox (id, job_type, payload, status, failure_reason, max_attempts, idempotency_key, created_at, updated_at) VALUES ($1, $2, jsonb_build_object('link_id', $3::text), $4, CASE WHEN $4 = 'failed' THEN 'permanent' END, 3, $5, $6, $6)")
                .bind(id)
                .bind(SUITE_EVENTS_DELIVER_JOB_TYPE)
                .bind(LINK.to_string())
                .bind(status)
                .bind(format!("{PREFIX}{position}"))
                .bind(ended.to_sqlx())
                .execute(&pool)
                .await?;
        }
        sqlx::query("INSERT INTO job_outbox (id, job_type, payload, max_attempts) SELECT gen_random_uuid(), $1, jsonb_build_object('link_id', gen_random_uuid()), 3 FROM generate_series(1, $2)")
            .bind(SUITE_EVENTS_DELIVER_JOB_TYPE)
            .bind(OTHER_JOBS)
            .execute(&pool)
            .await?;
        sqlx::raw_sql("ANALYZE job_outbox; ANALYZE suite_links")
            .execute(&pool)
            .await?;
        Ok(Self { container, pool })
    }

    async fn by_table(&self) -> Result<PgPool, sqlx::Error> {
        let options = self
            .container
            .connection_url()
            .parse::<PgConnectOptions>()?
            .options(BY_TABLE);
        PgPoolOptions::new().connect_with(options).await
    }

    async fn hold(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT id FROM job_outbox WHERE id = $1 FOR UPDATE")
            .bind(HELD)
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }

    async fn wait_for_lock_waits(&self, expected: i64) -> TestResult {
        tokio::time::timeout(LOCK_WAIT_LIMIT, async {
            while sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
                .fetch_one(&self.pool)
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

    async fn remaining_jobs(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE id = ANY($1)")
            .bind(IDS)
            .fetch_one(&self.pool)
            .await
    }
}

async fn insert_link(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO suite_links(id,user_id,peer_app,role,remote_link_id,remote_subject,
         secret_ciphertext,secret_nonce,secret_ring,secret_key_version,secret_record_id,
         sends,receives)
         VALUES($1,$2,'beta','authorizer',$3,'remote','\\x01','\\x02','suite',1,$4,'{}','{}')",
    )
    .bind(LINK)
    .bind(OWNER)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .execute(pool)
    .await
    .map(drop)
}

async fn migrate(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
        baukit_suite::SUITE_MIGRATION_SQL,
        baukit_suite::SUITE_RUNTIME_MIGRATION_SQL,
        baukit_suite::SUITE_LOCK_ORDER_MIGRATION_SQL,
        baukit_suite::SUITE_RECORD_IDS_MIGRATION_SQL,
        baukit_suite::SUITE_DELIVERY_PROBES_MIGRATION_SQL,
        baukit_suite::SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(pool).await?;
    }
    ring::migrate(pool).await?;
    Ok(())
}
