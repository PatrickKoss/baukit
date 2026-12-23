#![cfg(test)]
//! What each lease check of an open transaction keeps out, and what it lets through.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore, StoreError};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
const LEASE: Duration = Duration::from_secs(60);
const KIND: &str = "lease.check";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_result_committed_under_the_locking_check_allows_no_claim_before_its_commit()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (lease, now) = claimed_lease(&store).await?;
    let mut result = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut result, &lease, now)
            .await?
    );
    write_result(&mut result, &lease).await?;
    let expired = now + SignedDuration::try_from(LEASE)?;
    assert!(
        store
            .claim("worker-b", &[KIND], expired, LEASE)
            .await?
            .is_none(),
        "no other worker claims the job while the result is open"
    );
    result.commit().await?;

    let mut completion = pool.begin().await?;
    assert!(
        store
            .complete_lease_in_transaction(&mut completion, &lease, now)
            .await?
    );
    completion.commit().await?;
    assert_eq!(result_attempts(&pool, lease.job_id).await?, [1]);
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_result_that_outlasts_its_lease_stays_although_its_later_completion_is_refused()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (first, now) = claimed_lease(&store).await?;
    let mut result = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut result, &first, now)
            .await?
    );
    write_result(&mut result, &first).await?;
    result.commit().await?;

    let expired = now + SignedDuration::try_from(LEASE)?;
    let reclaimed = store
        .claim("worker-b", &[KIND], expired, LEASE)
        .await?
        .expect("the job is free once the result has committed");
    let second = JobLease::of(&reclaimed, "worker-b");
    assert_eq!(second.attempt, 2);
    let mut completion = pool.begin().await?;
    assert!(
        !store
            .complete_lease_in_transaction(&mut completion, &first, now)
            .await?
    );
    completion.rollback().await?;
    assert_eq!(
        result_attempts(&pool, first.job_id).await?,
        [1],
        "the second attempt finds the result of the first"
    );

    let mut stale = pool.begin().await?;
    assert!(
        !store
            .check_lease_held_in_transaction(&mut stale, &first, now)
            .await?,
        "the first attempt writes nothing more"
    );
    stale.rollback().await?;
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_lease_renews_while_a_transaction_that_checked_it_without_lock_is_open()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (lease, now) = claimed_lease(&store).await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_without_lock(&mut transaction, &lease, now)
            .await?
    );
    write_result(&mut transaction, &lease).await?;

    let renewed_at = now + SignedDuration::try_from(LEASE / 2)?;
    let after_first_lease = now + SignedDuration::try_from(LEASE * 5 / 4)?;
    assert!(
        tokio::time::timeout(LOCK_WAIT_LIMIT, store.heartbeat(&lease, LEASE, renewed_at))
            .await
            .expect("the renewal does not wait for the open transaction")?
    );
    assert!(
        store
            .complete_lease_in_transaction(&mut transaction, &lease, after_first_lease)
            .await?
    );
    transaction.commit().await?;
    assert_eq!(result_attempts(&pool, lease.job_id).await?, [1]);
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_transaction_that_checked_without_lock_cannot_complete_after_a_cancellation_or_a_later_claim()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (cancelled, now) = claimed_lease(&store).await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_without_lock(&mut transaction, &cancelled, now)
            .await?
    );
    assert!(
        tokio::time::timeout(
            LOCK_WAIT_LIMIT,
            store.request_cancellation(cancelled.job_id, now)
        )
        .await
        .expect("the cancellation does not wait for the open transaction")?
    );
    assert!(
        !store
            .complete_lease_in_transaction(&mut transaction, &cancelled, now)
            .await?
    );
    transaction.rollback().await?;
    assert!(store.cancel(&cancelled, now).await?);

    let (first, now) = claimed_lease(&store).await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_without_lock(&mut transaction, &first, now)
            .await?
    );
    let expired = now + SignedDuration::try_from(LEASE)?;
    let reclaimed = store
        .claim("worker-b", &[KIND], expired, LEASE)
        .await?
        .expect("an expired lease can be claimed while its old holder works");
    assert_eq!(reclaimed.attempts, 2);
    assert!(
        !store
            .complete_lease_in_transaction(&mut transaction, &first, now)
            .await?,
        "the first attempt no longer owns the job, even by a slow clock"
    );
    transaction.rollback().await?;
    assert!(
        store
            .complete(&JobLease::of(&reclaimed, "worker-b"), expired)
            .await?
    );
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn both_lease_checks_give_the_same_answer() -> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (held, now) = claimed_lease(&store).await?;
    let expired = now + SignedDuration::try_from(LEASE)?;
    for (lease, at, expected) in [
        (held.clone(), now, true),
        (held.clone(), expired, false),
        (JobLease::new(held.job_id, "worker-b", 1), now, false),
        (JobLease::new(held.job_id, "worker-a", 2), now, false),
        (JobLease::new(Uuid::new_v4(), "worker-a", 1), now, false),
    ] {
        assert_eq!(answers(&store, &pool, &lease, at).await?, [expected; 2]);
    }
    let mut transaction = pool.begin().await?;
    let unnamed = JobLease::new(held.job_id, "", 1);
    assert!(matches!(
        store
            .check_lease_held_without_lock(&mut transaction, &unnamed, now)
            .await,
        Err(StoreError::InvalidInput(_))
    ));
    transaction.rollback().await?;

    assert!(store.request_cancellation(held.job_id, now).await?);
    assert_eq!(answers(&store, &pool, &held, now).await?, [false; 2]);
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn answers(
    store: &PostgresJobStore,
    pool: &PgPool,
    lease: &JobLease,
    now: Timestamp,
) -> Result<[bool; 2], Box<dyn Error>> {
    let mut transaction = pool.begin().await?;
    let without_lock = store
        .check_lease_held_without_lock(&mut transaction, lease, now)
        .await?;
    let locking = store
        .check_lease_held_in_transaction(&mut transaction, lease, now)
        .await?;
    transaction.rollback().await?;
    Ok([without_lock, locking])
}

async fn write_result(
    transaction: &mut sqlx::PgConnection,
    lease: &JobLease,
) -> Result<(), Box<dyn Error>> {
    sqlx::query("INSERT INTO results (job_id, attempt) VALUES ($1, $2)")
        .bind(lease.job_id)
        .bind(i32::try_from(lease.attempt)?)
        .execute(transaction)
        .await?;
    Ok(())
}

async fn result_attempts(pool: &PgPool, job_id: Uuid) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar("SELECT attempt FROM results WHERE job_id = $1 ORDER BY attempt")
        .bind(job_id)
        .fetch_all(pool)
        .await
}

async fn claimed_lease(store: &PostgresJobStore) -> Result<(JobLease, Timestamp), Box<dyn Error>> {
    store.enqueue(NewJob::new(KIND, json!({}), 3)).await?;
    let now = Timestamp::now();
    let claimed = store
        .claim("worker-a", &[KIND], now, LEASE)
        .await?
        .expect("job claimed");
    Ok((JobLease::of(&claimed, "worker-a"), now))
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::query("CREATE TABLE results (job_id UUID NOT NULL, attempt INTEGER NOT NULL)")
        .execute(&pool)
        .await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}
