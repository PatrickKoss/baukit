#![cfg(test)]
//! Work of an earlier claim writes nothing once the job was claimed again, also when the next claim
//! has the same worker id and the same attempt number.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore, ReleaseReason};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::PgPool;

const LEASE: Duration = Duration::from_secs(60);
const KIND: &str = "lease.after-claim";
const WORKER: &str = "worker-a";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn work_left_over_from_a_deferred_attempt_cannot_write_the_next_one()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    for reason in [ReleaseReason::Deferred, ReleaseReason::Shutdown] {
        store.enqueue(NewJob::new(KIND, json!({}), 3)).await?;
        let now = Timestamp::now();
        let (attempt, left_over) = claim(&store, now).await?;
        assert!(store.release(&left_over, now, reason, now).await?.is_some());

        let (next_attempt, next) = claim(&store, now).await?;
        assert_eq!(next_attempt, attempt, "the release gave the attempt back");
        assert_lease_is_over(&pool, &store, &left_over, now).await?;
        assert!(store.complete(&next, now).await?);
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_worker_that_stalled_before_a_requeue_cannot_write_the_requeued_job()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    store.enqueue(NewJob::new(KIND, json!({}), 3)).await?;
    let start = Timestamp::now();
    let (first_attempt, stalled) = claim(&store, start).await?;

    let later = start + SignedDuration::try_from(LEASE)?;
    let (_, second) = claim(&store, later).await?;
    let failed = store.record_failure(&second, false, later, "rejected", later);
    assert!(failed.await?.is_some());
    let ids = [stalled.job_id];
    assert_eq!(store.requeue_failed_at(KIND, &ids, later).await?, ids);

    let (attempt, next) = claim(&store, later).await?;
    assert_eq!(attempt, first_attempt, "the requeue starts at attempt one");
    for old in [&stalled, &second] {
        assert_lease_is_over(&pool, &store, old, later).await?;
    }
    assert!(store.complete(&next, later).await?);
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn claim(
    store: &PostgresJobStore,
    now: Timestamp,
) -> Result<(u32, JobLease), Box<dyn Error>> {
    let job = store
        .claim(WORKER, &[KIND], now, LEASE)
        .await?
        .ok_or("no job to claim")?;
    Ok((job.attempts, JobLease::of(&job, WORKER)))
}

async fn assert_lease_is_over(
    pool: &PgPool,
    store: &PostgresJobStore,
    lease: &JobLease,
    now: Timestamp,
) -> Result<(), Box<dyn Error>> {
    assert!(!store.heartbeat(lease, LEASE, now).await?);
    assert!(!store.complete(lease, now).await?);
    assert!(!store.cancel(lease, now).await?);
    for retryable in [true, false] {
        let failed = store.record_failure(lease, retryable, now, "late", now);
        assert_eq!(failed.await?, None);
    }
    for reason in [
        ReleaseReason::Deferred,
        ReleaseReason::Shutdown,
        ReleaseReason::DeferredPastCap,
    ] {
        assert_eq!(store.release(lease, now, reason, now).await?, None);
    }
    let mut open = pool.begin().await?;
    assert!(
        !store
            .check_lease_held_in_transaction(&mut open, lease, now)
            .await?
    );
    assert!(
        !store
            .check_lease_held_without_lock(&mut open, lease, now)
            .await?
    );
    assert!(
        !store
            .complete_lease_in_transaction(&mut open, lease, now)
            .await?
    );
    assert!(
        !store
            .complete_lease_despite_cancellation_in_transaction(&mut open, lease, now)
            .await?
    );
    open.rollback().await?;
    Ok(())
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}
