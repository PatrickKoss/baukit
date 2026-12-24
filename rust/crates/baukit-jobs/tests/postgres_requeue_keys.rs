#![cfg(test)]
//! A requeue whose dedupe key another call takes at the same moment still requeues its other jobs.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{EnqueueOutcome, NewJob, PostgresJobStore, StoreError};
use serde_json::json;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::task::JoinHandle;
use uuid::Uuid;

const KIND: &str = "requeue.keys";
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
/// Far below the 35 seconds after which the store gives up on an answer.
const QUICK: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_requeues_of_different_jobs_with_one_key_requeue_one_of_them()
-> Result<(), Box<dyn Error>> {
    let database = Database::start().await?;
    database.failed(1, Some("one")).await?;
    database.failed(2, Some("one")).await?;
    let held = database.hold(&[1, 2]).await?;
    let first = database.requeue(&[1]);
    database.wait_for_lock_waits(1).await?;
    let second = database.requeue(&[2]);
    database.wait_for_lock_waits(2).await?;
    held.rollback().await?;

    let requeued = [first.await??, second.await??].concat();
    assert_eq!(requeued.len(), 1, "{requeued:?}");
    assert_eq!(database.pending().await?, requeued);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_requeue_whose_key_a_new_job_takes_requeues_the_others() -> Result<(), Box<dyn Error>> {
    let database = Database::start().await?;
    database.failed(1, Some("one")).await?;
    database.failed(2, None).await?;
    let held = database.hold(&[1]).await?;
    let requeue = database.requeue(&[1, 2]);
    database.wait_for_lock_waits(1).await?;
    let new = NewJob::new(KIND, json!({}), 3);
    let new = match database.store.enqueue_deduplicated(new, "one").await? {
        EnqueueOutcome { job, created: true } => job.id,
        outcome => return Err(format!("the key was taken: {outcome:?}").into()),
    };
    held.rollback().await?;

    assert_eq!(requeue.await??, [id(2)]);
    let mut pending = [id(2), new];
    pending.sort_unstable();
    assert_eq!(database.pending().await?, pending);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_requeues_that_take_each_others_keys_do_not_deadlock() -> Result<(), Box<dyn Error>> {
    let database = Database::start().await?;
    let keys = ["left", "stop-a", "right", "right", "stop-b", "left"];
    for (number, key) in (1..).zip(keys) {
        database.failed(number, Some(key)).await?;
    }
    let mut stops = database.pool.begin().await?;
    for (number, key) in [(11, "stop-a"), (12, "stop-b")] {
        insert(&mut *stops, number, "pending", Some(key)).await?;
    }
    let first = database.requeue(&[1, 2, 3]);
    database.wait_for_lock_waits(1).await?;
    let second = database.requeue(&[4, 5, 6]);
    database.wait_for_lock_waits(2).await?;
    stops.rollback().await?;

    let mut requeued = [first.await??, second.await??].concat();
    requeued.sort_unstable();
    assert_eq!(requeued, [id(1), id(2), id(3), id(5)]);
    assert_eq!(database.pending().await?, requeued);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_requeue_that_keeps_its_snapshot_returns_the_taken_key_as_an_error()
-> Result<(), Box<dyn Error>> {
    for isolation in ["repeatable read", "serializable"] {
        let database = Database::start().await?;
        database.failed(1, Some("one")).await?;
        database.failed(2, None).await?;
        let mut new = database.pool.begin().await?;
        insert(&mut *new, 3, "pending", Some("one")).await?;
        let store = PostgresJobStore::new(database.isolated(isolation).await?);
        let requeue =
            tokio::spawn(async move { store.requeue_failed(KIND, &[id(1), id(2)]).await });
        database.wait_for_lock_waits(1).await?;
        new.commit().await?;

        let refused = tokio::time::timeout(QUICK, requeue).await??;
        let Err(StoreError::Database(error)) = &refused else {
            return Err(format!("{isolation}: {refused:?}").into());
        };
        let code = error.as_database_error().and_then(|error| error.code());
        assert_eq!(code.as_deref(), Some("23505"), "{isolation}: {error}");
        assert_eq!(database.pending().await?, [id(3)], "{isolation}");
    }
    Ok(())
}

const fn id(number: u128) -> Uuid {
    Uuid::from_u128(number)
}

async fn insert(
    executor: impl sqlx::PgExecutor<'_>,
    number: u128,
    status: &str,
    key: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO job_outbox (id, job_type, payload, status, failure_reason, max_attempts, dedupe_key) VALUES ($1, $2, '{}', $3, CASE WHEN $3 = 'failed' THEN 'permanent' END, 3, $4)")
        .bind(id(number))
        .bind(KIND)
        .bind(status)
        .bind(key)
        .execute(executor)
        .await
        .map(drop)
}

struct Database {
    container: baukit_test::PostgresTestContainer,
    pool: PgPool,
    store: PostgresJobStore,
}

impl Database {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        Ok(Self {
            container,
            store: PostgresJobStore::new(pool.clone()),
            pool,
        })
    }

    async fn isolated(&self, level: &str) -> Result<PgPool, sqlx::Error> {
        let options = self
            .container
            .connection_url()
            .parse::<PgConnectOptions>()?
            .options([("default_transaction_isolation", level)]);
        PgPoolOptions::new().connect_with(options).await
    }

    async fn failed(&self, number: u128, key: Option<&str>) -> Result<(), sqlx::Error> {
        insert(&self.pool, number, "failed", key).await
    }

    async fn hold(
        &self,
        numbers: &[u128],
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
        let ids: Vec<Uuid> = numbers.iter().copied().map(id).collect();
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT id FROM job_outbox WHERE id = ANY($1) FOR UPDATE")
            .bind(ids)
            .execute(&mut *transaction)
            .await?;
        Ok(transaction)
    }

    fn requeue(&self, numbers: &[u128]) -> JoinHandle<Result<Vec<Uuid>, StoreError>> {
        let ids: Vec<Uuid> = numbers.iter().copied().map(id).collect();
        let store = self.store.clone();
        tokio::spawn(async move { store.requeue_failed(KIND, &ids).await })
    }

    async fn wait_for_lock_waits(&self, expected: i64) -> Result<(), Box<dyn Error>> {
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

    async fn pending(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT id FROM job_outbox WHERE job_type = $1 AND status = 'pending' ORDER BY id",
        )
        .bind(KIND)
        .fetch_all(&self.pool)
        .await
    }
}
