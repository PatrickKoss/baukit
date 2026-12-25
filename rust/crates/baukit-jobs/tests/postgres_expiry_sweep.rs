#![cfg(test)]
//! A claim ends expired jobs without waiting for one that a transaction still holds.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{ClaimedJob, JobStore as _, NewJob, PostgresJobStore, StoreError};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const LEASE: Duration = Duration::from_secs(60);
const HELD: &str = "sweep.held";
const DUE: &str = "sweep.due";
const GATE: i64 = 5_231;

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_passes_an_expired_last_attempt_that_a_transaction_holds()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (held, expired) = expired_job(&store, 1, false).await?;
    a_held_job_is_passed_and_ended_later(&pool, &store, held, expired, "failed").await?;
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_passes_an_expired_cancelled_job_that_a_transaction_holds()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (held, expired) = expired_job(&store, 3, true).await?;
    a_held_job_is_passed_and_ended_later(&pool, &store, held, expired, "cancelled").await?;
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cancelled_last_attempt_freed_during_a_claim_ends_as_cancelled()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (held, _) = expired_job(&store, 1, true).await?;
    let (gated, expired) = expired_job(&store, 1, true).await?;
    stop_the_end_of(&pool, gated).await?;
    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(GATE)
        .execute(&mut *gate)
        .await?;
    let holder = hold(&pool, held).await?;

    let claiming = store.clone();
    let claim =
        tokio::spawn(async move { claiming.claim("worker-b", &[DUE], expired, LEASE).await });
    wait_for_the_gate(&pool).await?;
    holder.rollback().await?;
    gate.rollback().await?;
    assert!(claim.await??.is_none());
    assert_eq!(status(&pool, gated).await?, "cancelled");
    assert_eq!(
        status(&pool, held).await?,
        "running",
        "the claim had already passed the job"
    );

    claim_due(&store, expired).await?;
    assert_eq!(status(&pool, held).await?, "cancelled");
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn a_held_job_is_passed_and_ended_later(
    pool: &PgPool,
    store: &PostgresJobStore,
    held: Uuid,
    expired: Timestamp,
    end: &str,
) -> Result<(), Box<dyn Error>> {
    let due = store.enqueue(NewJob::new(DUE, json!({}), 3)).await?.job.id;
    let holder = hold(pool, held).await?;
    let claimed = tokio::time::timeout(LOCK_WAIT_LIMIT, claim_due(store, expired))
        .await
        .expect("the claim does not wait for the held job")?;
    assert_eq!(claimed.map(|job| job.id), Some(due));
    assert_eq!(status(pool, held).await?, "running");
    holder.rollback().await?;

    assert!(claim_due(store, expired).await?.is_none());
    assert_eq!(status(pool, held).await?, end);
    Ok(())
}

async fn claim_due(
    store: &PostgresJobStore,
    now: Timestamp,
) -> Result<Option<ClaimedJob>, StoreError> {
    store.claim("worker-b", &[DUE], now, LEASE).await
}

async fn expired_job(
    store: &PostgresJobStore,
    max_attempts: u32,
    cancelled: bool,
) -> Result<(Uuid, Timestamp), Box<dyn Error>> {
    let id = store
        .enqueue(NewJob::new(HELD, json!({}), max_attempts))
        .await?
        .job
        .id;
    let now = Timestamp::now();
    let claimed = store.claim("worker-a", &[HELD], now, LEASE).await?;
    assert_eq!(claimed.map(|job| job.id), Some(id));
    if cancelled {
        assert!(store.request_cancellation(id, now).await?);
    }
    Ok((id, now + SignedDuration::try_from(LEASE)?))
}

async fn hold(pool: &PgPool, id: Uuid) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT id FROM job_outbox WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

async fn stop_the_end_of(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION stop_at_gate() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_advisory_xact_lock({GATE}); RETURN NEW; END; $$;
         CREATE TRIGGER stop_at_gate BEFORE UPDATE OF status ON job_outbox
         FOR EACH ROW WHEN (NEW.id = '{id}') EXECUTE FUNCTION stop_at_gate();"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn wait_for_the_gate(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(LOCK_WAIT_LIMIT, async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(pool)
        .await?
        {
            tokio::time::sleep(POLL).await;
        }
        Ok::<(), sqlx::Error>(())
    })
    .await??;
    Ok(())
}

async fn status(pool: &PgPool, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}
