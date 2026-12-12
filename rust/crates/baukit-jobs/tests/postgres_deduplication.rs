#![cfg(test)]
use jiff::Timestamp;
use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_jobs::{
    FailureDisposition, JobLease, JobStatus, JobStore as _, NewJob, POSTGRES_MIGRATION_0002_SQL,
    POSTGRES_MIGRATION_0003_SQL, POSTGRES_MIGRATION_0004_SQL, POSTGRES_MIGRATION_0005_SQL,
    POSTGRES_MIGRATION_0006_SQL, POSTGRES_MIGRATION_0007_SQL, POSTGRES_MIGRATION_0008_SQL,
    POSTGRES_MIGRATION_0009_SQL, POSTGRES_MIGRATION_0010_SQL, POSTGRES_MIGRATION_SQL,
    PostgresJobStore,
};
use jiff::SignedDuration;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Barrier;

const WAIT_LIMIT: Duration = Duration::from_secs(30);
const LEASE: Duration = Duration::from_secs(60);
const KEY: &str = "resource:42";
const KIND: &str = "cache.refresh";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn terminal_jobs_release_the_key_and_running_jobs_keep_it() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    for terminal_status in [
        JobStatus::Succeeded,
        JobStatus::Failed,
        JobStatus::Cancelled,
    ] {
        let original = store.enqueue_deduplicated(new_job(), KEY).await?;
        assert!(original.created);
        let now = Timestamp::now();
        let claimed = store
            .claim("worker", &[KIND], now, LEASE)
            .await?
            .expect("job claimed");
        assert_eq!(claimed.id, original.job.id);
        let duplicate = store
            .enqueue_deduplicated(NewJob::new(KIND, json!({"ignored": true}), 99), KEY)
            .await?;
        assert!(!duplicate.created);
        assert_eq!(
            duplicate.job, claimed,
            "a duplicate does not update the row"
        );

        let lease = JobLease::new(claimed.id, "worker", claimed.attempts);
        match terminal_status {
            JobStatus::Succeeded => {
                let mut transaction = pool.begin().await?;
                assert!(
                    store
                        .complete_lease_in_transaction(&mut transaction, &lease, now)
                        .await?
                );
                transaction.commit().await?;
            }
            JobStatus::Failed => assert_eq!(
                store
                    .record_failure(&lease, false, now, "permanent", now)
                    .await?,
                Some(FailureDisposition::Failed)
            ),
            JobStatus::Cancelled => {
                assert!(store.request_cancellation(claimed.id, now).await?);
                let duplicate = store.enqueue_deduplicated(new_job(), KEY).await?;
                assert!(!duplicate.created, "a running cancellation is still active");
                assert_eq!(duplicate.job.id, claimed.id);
                assert!(
                    store
                        .cancel(&JobLease::new(claimed.id, "worker", claimed.attempts), now)
                        .await?
                );
            }
            other => panic!("unexpected test status {other:?}"),
        }
        let replacement = store.enqueue_deduplicated(new_job(), KEY).await?;
        assert!(replacement.created);
        assert_ne!(replacement.job.id, original.job.id);
        assert!(
            store
                .request_cancellation(replacement.job.id, Timestamp::now())
                .await?
        );
        let stored_key: String =
            sqlx::query_scalar("SELECT dedupe_key FROM job_outbox WHERE id = $1")
                .bind(original.job.id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            stored_key, KEY,
            "terminal jobs retain the key for inspection"
        );
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_retries_and_expired_leases_keep_the_key_until_terminal()
-> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let scheduled = Timestamp::now() + SignedDuration::from_hours(1);
    let original = store
        .enqueue_deduplicated(new_job().run_after(scheduled), KEY)
        .await?;
    let duplicate = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job, original.job);
    let first = store
        .claim("worker-a", &[KIND], scheduled, LEASE)
        .await?
        .expect("scheduled job claimed");
    let retry_at = scheduled + SignedDuration::from_mins(1);
    assert_eq!(
        store
            .record_failure(
                &JobLease::new(first.id, "worker-a", first.attempts),
                true,
                retry_at,
                "temporary",
                scheduled
            )
            .await?,
        Some(FailureDisposition::Retry)
    );
    let duplicate = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job.status, JobStatus::Pending);
    assert_eq!(
        duplicate.job.run_after.as_microsecond(),
        retry_at.as_microsecond()
    );
    assert_eq!(duplicate.job.attempts, 1);
    store
        .claim("worker-b", &[KIND], retry_at, Duration::from_secs(1))
        .await?
        .expect("retry claimed");
    assert!(!store.enqueue_deduplicated(new_job(), KEY).await?.created);
    let reclaimed_at = retry_at + SignedDuration::from_secs(2);
    let reclaimed = store
        .claim("worker-c", &[KIND], reclaimed_at, Duration::from_secs(1))
        .await?
        .expect("expired lease reclaimed");
    assert_eq!(reclaimed.id, first.id);
    assert_eq!(reclaimed.attempts, 3);
    assert!(!store.enqueue_deduplicated(new_job(), KEY).await?.created);
    let expired_at = reclaimed_at + SignedDuration::from_secs(2);
    assert!(
        store
            .claim("worker-d", &[KIND], expired_at, LEASE)
            .await?
            .is_none()
    );
    let replacement = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(
        replacement.created,
        "exhausted lease recovery releases the key"
    );
    assert!(
        store
            .request_cancellation(replacement.job.id, Timestamp::now())
            .await?
    );
    let pending_replacement = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(
        pending_replacement.created,
        "pending cancellation releases the key"
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_enqueues_insert_one_active_row() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    const PRODUCERS: usize = 8;
    let barrier = Arc::new(Barrier::new(PRODUCERS + 1));
    let mut tasks = Vec::new();
    for producer in 0..PRODUCERS {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .enqueue_deduplicated(NewJob::new(KIND, json!({"producer": producer}), 3), KEY)
                .await
        }));
    }
    barrier.wait().await;
    tokio::time::timeout(WAIT_LIMIT, async {
        let mut created = 0;
        let mut original = None;
        for task in tasks {
            let outcome = task.await??;
            created += usize::from(outcome.created);
            if let Some(original) = &original {
                assert_eq!(&outcome.job, original);
            } else {
                original = Some(outcome.job);
            }
        }
        assert_eq!(created, 1);
        Ok::<(), Box<dyn Error>>(())
    })
    .await??;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM job_outbox")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 1);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn uncommitted_enqueues_serialize_and_rollback_releases_the_key() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool, store) = fixture().await?;
    for commit in [true, false] {
        let key = format!("{KEY}:{commit}");
        let mut transaction = pool.begin().await?;
        let original = store
            .enqueue_deduplicated_in_transaction(&mut transaction, new_job(), &key)
            .await?;
        let visible: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM job_outbox WHERE id = $1)")
                .bind(original.job.id)
                .fetch_one(&pool)
                .await?;
        assert!(!visible, "caller-owned transaction has not committed");
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *transaction)
            .await?;
        let concurrent_store = store.clone();
        let concurrent_key = key.clone();
        let concurrent = tokio::spawn(async move {
            concurrent_store
                .enqueue_deduplicated(new_job(), &concurrent_key)
                .await
        });
        wait_for_blocked_query(&pool, blocker).await?;
        assert!(!concurrent.is_finished());
        if commit {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        let result = tokio::time::timeout(WAIT_LIMIT, concurrent).await???;
        assert_eq!(result.created, !commit);
        if commit {
            assert_eq!(result.job, original.job);
        } else {
            assert_ne!(result.job.id, original.job.id);
        }
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn returning_an_active_job_holds_its_lock_until_transaction_end() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool, store) = fixture().await?;
    let original = store.enqueue_deduplicated(new_job(), KEY).await?;
    let now = Timestamp::now();
    store
        .claim("worker", &[KIND], now, LEASE)
        .await?
        .expect("claimed");
    let mut transaction = pool.begin().await?;
    let duplicate = store
        .enqueue_deduplicated_in_transaction(&mut transaction, new_job(), KEY)
        .await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job.id, original.job.id);
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *transaction)
        .await?;
    let completion_store = store.clone();
    let completion = tokio::spawn(async move {
        completion_store
            .complete(&JobLease::new(original.job.id, "worker", 1), now)
            .await
    });
    wait_for_blocked_query(&pool, blocker).await?;
    assert!(!completion.is_finished());
    transaction.commit().await?;
    assert!(tokio::time::timeout(WAIT_LIMIT, completion).await???);
    assert!(store.enqueue_deduplicated(new_job(), KEY).await?.created);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn completion_between_insert_and_lookup_retries_with_a_new_job() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool, store) = fixture().await?;
    let original = store.enqueue_deduplicated(new_job(), KEY).await?;
    let now = Timestamp::now();
    store
        .claim("worker", &[KIND], now, LEASE)
        .await?
        .expect("claimed");
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(
                &mut transaction,
                &JobLease::new(original.job.id, "worker", 1),
                now
            )
            .await?
    );
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *transaction)
        .await?;
    let concurrent_store = store.clone();
    let concurrent =
        tokio::spawn(async move { concurrent_store.enqueue_deduplicated(new_job(), KEY).await });
    wait_for_blocked_query(&pool, blocker).await?;
    let query: String = sqlx::query_scalar(
        "SELECT query FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND wait_event_type = 'Lock'",
    ).bind(blocker).fetch_one(&pool).await?;
    assert!(
        query.starts_with("SELECT"),
        "enqueue reached the lookup: {query}"
    );
    assert!(
        store
            .complete_lease_in_transaction(
                &mut transaction,
                &JobLease::new(original.job.id, "worker", 1),
                now
            )
            .await?
    );
    transaction.commit().await?;
    let replacement = tokio::time::timeout(WAIT_LIMIT, concurrent).await???;
    assert!(replacement.created, "the conflicting job is now terminal");
    assert_ne!(replacement.job.id, original.job.id);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn forward_migration_preserves_legacy_keys_and_keeps_modes_independent()
-> Result<(), Box<dyn Error>> {
    let fixture = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    for migration in [
        POSTGRES_MIGRATION_SQL,
        POSTGRES_MIGRATION_0002_SQL,
        POSTGRES_MIGRATION_0003_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let store = PostgresJobStore::new(pool.clone());
    let legacy_id = uuid::Uuid::now_v7();
    sqlx::query("INSERT INTO job_outbox (id, job_type, payload, max_attempts, idempotency_key) VALUES ($1, $2, '{}', 3, $3)")
        .bind(legacy_id)
        .bind(KIND)
        .bind(KEY)
        .execute(&pool)
        .await?;
    let before: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(job_outbox) FROM job_outbox WHERE id = $1")
            .bind(legacy_id)
            .fetch_one(&pool)
            .await?;
    sqlx::raw_sql(POSTGRES_MIGRATION_0004_SQL)
        .execute(&pool)
        .await?;
    let mut after: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(job_outbox) FROM job_outbox WHERE id = $1")
            .bind(legacy_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        after
            .as_object_mut()
            .expect("row object")
            .remove("dedupe_key"),
        Some(serde_json::Value::Null)
    );
    assert_eq!(
        after
            .as_object_mut()
            .expect("row object")
            .remove("pending_dedupe_key"),
        Some(serde_json::Value::Null)
    );
    assert_eq!(before, after);
    sqlx::raw_sql(POSTGRES_MIGRATION_0005_SQL)
        .execute(&pool)
        .await?;
    for migration in [
        POSTGRES_MIGRATION_0006_SQL,
        POSTGRES_MIGRATION_0007_SQL,
        POSTGRES_MIGRATION_0008_SQL,
        POSTGRES_MIGRATION_0009_SQL,
        POSTGRES_MIGRATION_0010_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    assert!(
        store
            .request_cancellation(legacy_id, Timestamp::now())
            .await?
    );
    let duplicate = store.enqueue(new_job().idempotency_key(KEY)).await?;
    assert!(!duplicate.created, "legacy idempotency is permanent");
    assert_eq!(duplicate.job.id, legacy_id);
    let active = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(active.created, "the key modes are independent");
    assert!(active.job.idempotency_key.is_none());
    assert_eq!(active.job.dedupe_key.as_deref(), Some(KEY));
    assert!(active.job.pending_dedupe_key.is_none());
    let other_type = store
        .enqueue_deduplicated(NewJob::new("other.refresh", json!({}), 3), KEY)
        .await?;
    assert!(other_type.created, "keys are scoped by type");
    let unkeyed = store.enqueue(new_job()).await?;
    assert!(unkeyed.created, "unkeyed jobs do not occupy a dedupe key");
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_jobs_allow_one_followup_per_claim() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let original = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(original.created);
    assert_eq!(original.job.pending_dedupe_key.as_deref(), Some(KEY));
    assert!(original.job.dedupe_key.is_none());
    let running = store
        .claim("worker-a", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("claimed");
    assert_eq!(running.id, original.job.id);
    assert!(
        running.pending_dedupe_key.is_none(),
        "claim releases the reservation"
    );

    let followup = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(followup.created);
    assert_ne!(followup.job.id, running.id);
    let duplicate = store
        .enqueue_pending_deduplicated(
            NewJob::new(KIND, json!({"ignored": true}), 99)
                .run_after(Timestamp::now() + SignedDuration::from_hours(1)),
            KEY,
        )
        .await?;
    assert!(!duplicate.created);
    assert_eq!(
        duplicate.job, followup.job,
        "a duplicate preserves the original input"
    );
    let second = store
        .claim("worker-b", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("follow-up claimed");
    assert_eq!(second.id, followup.job.id);
    assert!(second.pending_dedupe_key.is_none());
    let third = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(
        third.created,
        "claiming the follow-up permits the next enqueue"
    );
    assert_ne!(third.job.id, second.id);
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status = 'running'), count(*) FILTER (WHERE status = 'pending') FROM job_outbox"
    ).fetch_one(&pool).await?;
    assert_eq!(counts, (2, 1));

    assert!(
        store
            .complete(
                &JobLease::new(running.id, "worker-a", running.attempts),
                Timestamp::now()
            )
            .await?
    );
    let now = Timestamp::now();
    assert_eq!(
        store
            .record_failure(
                &JobLease::new(second.id, "worker-b", second.attempts),
                false,
                now,
                "permanent",
                now
            )
            .await?,
        Some(FailureDisposition::Failed)
    );
    assert!(
        store
            .request_cancellation(third.job.id, Timestamp::now())
            .await?
    );
    assert!(
        store
            .enqueue_pending_deduplicated(new_job(), KEY)
            .await?
            .created,
        "succeeded, failed, and cancelled jobs do not reserve the key"
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_pending_enqueues_create_one_followup_during_a_run() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool, store) = fixture().await?;
    store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    let running = store
        .claim("worker", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("claimed");
    const PRODUCERS: usize = 8;
    let barrier = Arc::new(Barrier::new(PRODUCERS + 1));
    let mut tasks = Vec::new();
    for producer in 0..PRODUCERS {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .enqueue_pending_deduplicated(
                    NewJob::new(KIND, json!({"producer": producer}), 3),
                    KEY,
                )
                .await
        }));
    }
    barrier.wait().await;
    tokio::time::timeout(WAIT_LIMIT, async {
        let mut created = 0;
        let mut followup = None;
        for task in tasks {
            let outcome = task.await??;
            created += usize::from(outcome.created);
            assert_ne!(outcome.job.id, running.id);
            assert_eq!(outcome.job.status, JobStatus::Pending);
            assert_eq!(outcome.job.pending_dedupe_key.as_deref(), Some(KEY));
            if let Some(followup) = &followup {
                assert_eq!(&outcome.job, followup);
            } else {
                followup = Some(outcome.job);
            }
        }
        assert_eq!(created, 1);
        Ok::<(), Box<dyn Error>>(())
    })
    .await??;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE status = 'pending' AND pending_dedupe_key = $1) FROM job_outbox"
    ).bind(KEY).fetch_one(&pool).await?;
    assert_eq!(counts, (2, 1));
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_retries_and_lease_recovery_do_not_collide_with_followups()
-> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let original = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    let now = Timestamp::now();
    let running = store
        .claim("worker-a", &[KIND], now, LEASE)
        .await?
        .expect("claimed");
    let followup = store
        .enqueue_pending_deduplicated(
            new_job().run_after(now + SignedDuration::from_hours(1)),
            KEY,
        )
        .await?;
    let retry_at = now + SignedDuration::from_secs(2);
    assert_eq!(
        store
            .record_failure(
                &JobLease::new(running.id, "worker-a", running.attempts),
                true,
                retry_at,
                "temporary",
                now
            )
            .await?,
        Some(FailureDisposition::Retry)
    );
    let duplicate = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job, followup.job);
    let retried = store
        .claim("worker-b", &[KIND], retry_at, Duration::from_secs(1))
        .await?
        .expect("retry claimed");
    assert_eq!(retried.id, original.job.id);
    assert_eq!(retried.attempts, 2);
    assert!(retried.pending_dedupe_key.is_none());
    let recovered_at = retry_at + SignedDuration::from_secs(2);
    let recovered = store
        .claim("worker-c", &[KIND], recovered_at, Duration::from_secs(1))
        .await?
        .expect("lease recovered");
    assert_eq!(recovered.id, original.job.id);
    assert_eq!(recovered.attempts, 3);
    assert!(recovered.pending_dedupe_key.is_none());
    assert!(
        store
            .claim(
                "worker-d",
                &[KIND],
                recovered_at + SignedDuration::from_secs(2),
                LEASE
            )
            .await?
            .is_none()
    );
    let status: String = sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
        .bind(original.job.id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "failed");
    assert_eq!(
        store
            .enqueue_pending_deduplicated(new_job(), KEY)
            .await?
            .job,
        followup.job
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn mixed_deduplication_modes_reserve_independent_keys() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let active = store.enqueue_deduplicated(new_job(), KEY).await?;
    let pending = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(active.created && pending.created);
    assert_ne!(active.job.id, pending.job.id);
    assert_eq!(
        store.enqueue_deduplicated(new_job(), KEY).await?.job,
        active.job
    );
    assert_eq!(
        store
            .enqueue_pending_deduplicated(new_job(), KEY)
            .await?
            .job,
        pending.job
    );
    let running_active = store
        .claim("worker-a", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("active claimed");
    assert_eq!(running_active.id, active.job.id);
    assert_eq!(running_active.dedupe_key.as_deref(), Some(KEY));
    let running_pending = store
        .claim("worker-b", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("pending claimed");
    assert_eq!(running_pending.id, pending.job.id);
    let followup = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(
        followup.created,
        "the active-mode index does not block the follow-up"
    );
    let duplicate = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job, running_active);
    assert!(
        store
            .complete(
                &JobLease::new(running_active.id, "worker-a", running_active.attempts),
                Timestamp::now()
            )
            .await?
    );
    let replacement = store.enqueue_deduplicated(new_job(), KEY).await?;
    assert!(
        replacement.created,
        "pending-only jobs do not block active-mode replacement"
    );
    assert_eq!(
        store
            .enqueue_pending_deduplicated(new_job(), KEY)
            .await?
            .job,
        followup.job
    );
    let other_type = store
        .enqueue_pending_deduplicated(NewJob::new("other.refresh", json!({}), 3), KEY)
        .await?;
    assert!(other_type.created, "pending keys are scoped by type");
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_transaction_rolls_back_and_locks_duplicates_until_commit()
-> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let mut transaction = pool.begin().await?;
    let rolled_back = store
        .enqueue_pending_deduplicated_in_transaction(&mut transaction, new_job(), KEY)
        .await?;
    let visible: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM job_outbox WHERE id = $1)")
            .bind(rolled_back.job.id)
            .fetch_one(&pool)
            .await?;
    assert!(!visible);
    transaction.rollback().await?;
    let original = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(original.created);
    assert_ne!(original.job.id, rolled_back.job.id);
    let mut transaction = pool.begin().await?;
    let duplicate = store
        .enqueue_pending_deduplicated_in_transaction(&mut transaction, new_job(), KEY)
        .await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job, original.job);
    assert!(
        store
            .claim("worker", &[KIND], Timestamp::now(), LEASE)
            .await?
            .is_none(),
        "claim skips the locked pending duplicate"
    );
    transaction.commit().await?;
    let claimed = store
        .claim("worker", &[KIND], Timestamp::now(), LEASE)
        .await?
        .expect("claim after commit");
    assert_eq!(claimed.id, original.job.id);
    assert!(
        store
            .enqueue_pending_deduplicated(new_job(), KEY)
            .await?
            .created
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn product_backfill_keys_only_the_newest_legacy_pending_row() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool, store) = fixture().await?;
    let mut older_job = new_job().idempotency_key("legacy:older");
    older_job.created_at -= SignedDuration::from_mins(1);
    let older = store.enqueue(older_job).await?;
    let legacy = store.enqueue(new_job().idempotency_key(KEY)).await?;
    assert!(legacy.job.pending_dedupe_key.is_none());
    let extra = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(extra.created, "unkeyed legacy rows do not deduplicate");
    assert!(
        store
            .request_cancellation(extra.job.id, Timestamp::now())
            .await?
    );

    let mut transaction = pool.begin().await?;
    sqlx::query("LOCK TABLE job_outbox IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;
    let backfilled = sqlx::query(
        "WITH newest AS (
            SELECT DISTINCT ON (payload->>'resource_id')
                id, 'resource:' || (payload->>'resource_id') AS dedupe_key
            FROM job_outbox
            WHERE job_type = 'cache.refresh' AND status = 'pending'
                AND payload->>'resource_id' IS NOT NULL
            ORDER BY payload->>'resource_id', created_at DESC, id DESC
        )
        UPDATE job_outbox AS job
        SET pending_dedupe_key = newest.dedupe_key
        FROM newest
        WHERE job.id = newest.id",
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    assert_eq!(backfilled.rows_affected(), 1);
    let older_unkeyed: bool = sqlx::query_scalar(
        "SELECT status = 'pending' AND pending_dedupe_key IS NULL FROM job_outbox WHERE id = $1",
    )
    .bind(older.job.id)
    .fetch_one(&pool)
    .await?;
    assert!(
        older_unkeyed,
        "older pending rows remain outside deduplication"
    );

    let duplicate = store.enqueue_pending_deduplicated(new_job(), KEY).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job.id, legacy.job.id);
    assert_eq!(duplicate.job.pending_dedupe_key.as_deref(), Some(KEY));
    assert_eq!(duplicate.job.idempotency_key.as_deref(), Some(KEY));
    assert!(
        store
            .request_cancellation(duplicate.job.id, Timestamp::now())
            .await?
    );
    let permanent = store.enqueue(new_job().idempotency_key(KEY)).await?;
    assert!(
        !permanent.created,
        "backfill preserves permanent idempotency"
    );
    assert_eq!(permanent.job.pending_dedupe_key.as_deref(), Some(KEY));
    assert_eq!(permanent.job.status, JobStatus::Cancelled);
    pool.close().await;
    Ok(())
}

fn new_job() -> NewJob {
    NewJob::new(KIND, json!({"resource_id": 42}), 3)
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}

async fn wait_for_blocked_query(pool: &PgPool, blocker: i32) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(WAIT_LIMIT, async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) AND wait_event_type = 'Lock')",
            )
            .bind(blocker)
            .fetch_one(pool)
            .await?;
            if blocked {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_captured_request_records_each_created_job_once() -> Result<(), Box<dyn Error>> {
    use baukit_core::capture::{RecordingHandle, scope};

    let (_fixture, _pool, store) = fixture().await?;
    let handle = RecordingHandle::default();
    let (plain, deduplicated, again) = scope(handle.clone(), async {
        let plain = store.enqueue(NewJob::new(KIND, json!({"n": 1}), 3)).await?;
        let deduplicated = store
            .enqueue_deduplicated(NewJob::new(KIND, json!({"n": 2}), 3), KEY)
            .await?;
        let again = store
            .enqueue_deduplicated(NewJob::new(KIND, json!({"n": 3}), 3), KEY)
            .await?;
        Ok::<_, baukit_jobs::StoreError>((plain, deduplicated, again))
    })
    .await?;
    assert!(!again.created);
    let recorded: Vec<(String, serde_json::Value)> = handle
        .take()
        .jobs
        .into_iter()
        .map(|job| (job.job_id, job.payload))
        .collect();
    assert_eq!(
        recorded,
        vec![
            (plain.job.id.to_string(), json!({"n": 1})),
            (deduplicated.job.id.to_string(), json!({"n": 2})),
        ]
    );
    Ok(())
}
