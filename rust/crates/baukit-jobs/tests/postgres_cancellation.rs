#![cfg(test)]
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{
    CancellationOutcome, JobLease, JobStore as _, NewJob, PostgresJobStore, StoreError,
};
use jiff::SignedDuration;
use serde_json::json;
use sqlx::PgPool;

const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);
const CHECKED_LEASE: Duration = Duration::from_secs(60);

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_cancellation_covers_pending_and_running_lifecycle() -> Result<(), Box<dyn Error>>
{
    let (fixture, pool, store) = fixture().await?;
    let pending = store
        .enqueue(NewJob::new("cancel.pending", json!({}), 3))
        .await?
        .job;
    let now = Timestamp::now();
    assert!(store.request_cancellation(pending.id, now).await?);
    assert_eq!(status(&pool, pending.id).await?, "cancelled");

    let running = store
        .enqueue(NewJob::new("cancel.running", json!({}), 3))
        .await?
        .job;
    let now = Timestamp::now();
    store
        .claim(
            "worker-a",
            &["cancel.running"],
            now,
            Duration::from_secs(30),
        )
        .await?
        .expect("running job claimed");
    assert!(store.request_cancellation(running.id, now).await?);
    assert!(store.cancellation_requested(running.id).await?);
    assert!(
        !store
            .complete(&JobLease::new(running.id, "worker-a", 1), now)
            .await?,
        "completion must not overtake cancellation"
    );
    assert!(
        store
            .cancel(&JobLease::new(running.id, "worker-a", 1), now)
            .await?
    );
    assert_eq!(status(&pool, running.id).await?, "cancelled");
    assert!(!store.request_cancellation(running.id, now).await?);

    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn work_that_cannot_be_undone_completes_despite_a_cancellation() -> Result<(), Box<dyn Error>>
{
    let (fixture, pool, store) = fixture().await?;
    let job = store
        .enqueue(NewJob::new("cancel.finished", json!({}), 3))
        .await?
        .job;
    let now = Timestamp::now();
    let lease_for = Duration::from_secs(30);
    store
        .claim("worker-a", &["cancel.finished"], now, lease_for)
        .await?
        .expect("job claimed");
    assert!(store.request_cancellation(job.id, now).await?);
    let mut transaction = pool.begin().await?;
    for (worker, attempt, owned) in [
        ("worker-b", 1, false),
        ("worker-a", 2, false),
        ("worker-a", 1, true),
    ] {
        let lease = JobLease::new(job.id, worker, attempt);
        assert_eq!(
            store
                .complete_lease_despite_cancellation_in_transaction(&mut transaction, &lease, now)
                .await?,
            owned,
            "{worker} attempt {attempt}"
        );
    }
    transaction.commit().await?;
    assert_eq!(status(&pool, job.id).await?, "succeeded");

    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_key_cancellation_is_scoped_and_transactional() -> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let key = "connection:é%_:";
    for prefix in [false, true] {
        for lifecycle in ["pending", "running", "succeeded", "failed", "cancelled"] {
            let case = KeyCancellationCase {
                store: &store,
                pool: &pool,
                kind: format!("cancel.{prefix}.{lifecycle}"),
                key,
                prefix,
                lifecycle,
            };
            case.assert_cancellation().await?;
        }
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

struct KeyCancellationCase<'a> {
    store: &'a PostgresJobStore,
    pool: &'a PgPool,
    kind: String,
    key: &'a str,
    prefix: bool,
    lifecycle: &'a str,
}

impl KeyCancellationCase<'_> {
    async fn assert_cancellation(&self) -> Result<(), Box<dyn Error>> {
        let matching_key = if self.prefix {
            format!("{}slot:1", self.key)
        } else {
            self.key.to_owned()
        };
        let matching = self.keyed(&self.kind, &matching_key).await?;
        let untouched = self.untouched_jobs(&matching_key).await?;
        let before = job_state(self.pool, matching).await?;
        let now = Timestamp::now();
        let expected = CancellationOutcome {
            cancelled_pending: u64::from(self.lifecycle == "pending"),
            cancellation_requested_running: u64::from(self.lifecycle == "running"),
        };
        for commit in [false, true] {
            self.cancel_in_transaction(now, matching, &before, &expected, commit)
                .await?;
        }
        self.assert_matching_after(matching, &before, now).await?;
        for (id, state) in untouched {
            assert_eq!(
                job_state(self.pool, id).await?,
                state,
                "non-matching rows stay untouched"
            );
        }
        Ok(())
    }

    async fn keyed(&self, kind: &str, key: &str) -> Result<uuid::Uuid, Box<dyn Error>> {
        keyed_job(self.store, self.pool, kind, key, self.lifecycle).await
    }

    async fn snapshot(
        &self,
        id: uuid::Uuid,
    ) -> Result<(uuid::Uuid, serde_json::Value), Box<dyn Error>> {
        Ok((id, job_state(self.pool, id).await?))
    }

    async fn untouched_jobs(
        &self,
        matching_key: &str,
    ) -> Result<Vec<(uuid::Uuid, serde_json::Value)>, Box<dyn Error>> {
        let mut untouched = Vec::new();
        for other_key in ["connection:éanythingX:slot:2", "connection:é%_", "other"] {
            untouched.push(
                self.snapshot(self.keyed(&self.kind, other_key).await?)
                    .await?,
            );
        }
        if !self.prefix {
            let id = self
                .keyed(&self.kind, &format!("{}slot:2", self.key))
                .await?;
            untouched.push(self.snapshot(id).await?);
        }
        let other = self
            .keyed(&format!("{}.other", self.kind), matching_key)
            .await?;
        untouched.push(self.snapshot(other).await?);
        let unkeyed = self
            .store
            .enqueue(NewJob::new(&self.kind, json!({}), 3))
            .await?
            .job;
        untouched.push(self.snapshot(unkeyed.id).await?);
        Ok(untouched)
    }

    async fn cancel_in_transaction(
        &self,
        now: jiff::Timestamp,
        matching: uuid::Uuid,
        before: &serde_json::Value,
        expected: &CancellationOutcome,
        commit: bool,
    ) -> Result<(), Box<dyn Error>> {
        let mut transaction = self.pool.begin().await?;
        let outcome = if self.prefix {
            self.store
                .request_cancellation_by_key_prefix_in_transaction(
                    &mut transaction,
                    &self.kind,
                    self.key,
                    now,
                )
                .await?
        } else {
            self.store
                .request_cancellation_by_key_in_transaction(
                    &mut transaction,
                    &self.kind,
                    self.key,
                    now,
                )
                .await?
        };
        assert_eq!(&outcome, expected);
        assert_eq!(
            &job_state(self.pool, matching).await?,
            before,
            "changes are invisible before commit"
        );
        if commit {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
            assert_eq!(
                &job_state(self.pool, matching).await?,
                before,
                "rollback preserves the entire row"
            );
        }
        Ok(())
    }

    async fn assert_matching_after(
        &self,
        matching: uuid::Uuid,
        before: &serde_json::Value,
        now: jiff::Timestamp,
    ) -> Result<(), Box<dyn Error>> {
        let after = job_state(self.pool, matching).await?;
        match self.lifecycle {
            "pending" => {
                assert_eq!(after["status"], "cancelled");
                assert!(after["locked_by"].is_null());
                assert!(after["locked_until"].is_null());
                assert!(after["cancel_requested_at"].is_null());
            }
            "running" => {
                assert_eq!(after["status"], "running");
                assert_eq!(after["locked_by"], before["locked_by"]);
                assert_eq!(after["locked_until"], before["locked_until"]);
                assert!(!after["cancel_requested_at"].is_null());
                assert!(self.store.cancellation_requested(matching).await?);
                let lease = JobLease::new(matching, "cancel-worker", 0);
                assert!(!self.store.complete(&lease, now).await?);
                assert!(self.store.cancel(&lease, now).await?);
            }
            _ => assert_eq!(&after, before, "terminal rows stay untouched"),
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_prefix_cancellation_counts_multiple_jobs_and_rejects_invalid_input()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    for (key, lifecycle) in [
        ("connection:%_:pending:1", "pending"),
        ("connection:%_:pending:2", "pending"),
        ("connection:%_:running:1", "running"),
        ("connection:%_:running:2", "running"),
        ("connection:%_:running:3", "running"),
    ] {
        keyed_job(&store, &pool, "cancel.batch", key, lifecycle).await?;
    }
    let now = Timestamp::now();
    let mut transaction = pool.begin().await?;
    assert_invalid_cancellation_input_is_rejected(&store, &mut transaction, now).await;
    assert_eq!(
        store
            .request_cancellation_by_key_prefix_in_transaction(
                &mut transaction,
                "cancel.batch",
                "missing",
                now
            )
            .await?,
        CancellationOutcome::default()
    );
    assert_eq!(
        store
            .request_cancellation_by_key_prefix_in_transaction(
                &mut transaction,
                "cancel.batch",
                "connection:%_:",
                now
            )
            .await?,
        CancellationOutcome {
            cancelled_pending: 2,
            cancellation_requested_running: 3
        }
    );
    assert_eq!(
        store
            .request_cancellation_by_key_prefix_in_transaction(
                &mut transaction,
                "cancel.batch",
                "connection:%_:",
                now
            )
            .await?,
        CancellationOutcome {
            cancelled_pending: 0,
            cancellation_requested_running: 3
        }
    );
    transaction.commit().await?;
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn assert_invalid_cancellation_input_is_rejected(
    store: &PostgresJobStore,
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    now: jiff::Timestamp,
) {
    for prefix in ["", " ", &"x".repeat(501)] {
        assert!(matches!(
            store
                .request_cancellation_by_key_prefix_in_transaction(
                    transaction,
                    "cancel.batch",
                    prefix,
                    now
                )
                .await,
            Err(StoreError::InvalidInput(_))
        ));
    }
    assert!(matches!(
        store
            .request_cancellation_by_key_in_transaction(transaction, "", "key", now)
            .await,
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store
            .request_cancellation_by_key_in_transaction(transaction, "cancel.batch", "", now)
            .await,
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store
            .request_cancellation_by_key_prefix_in_transaction(transaction, "", "key", now)
            .await,
        Err(StoreError::InvalidInput(_))
    ));
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_transaction_lease_check_matches_completion_ownership()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let job = store
        .enqueue(NewJob::new("lease.check", json!({}), 3))
        .await?
        .job;
    let now = Timestamp::now();
    let held = JobLease::new(job.id, "worker-a", 1);
    let mut transaction = pool.begin().await?;
    assert!(
        !store
            .check_lease_held_in_transaction(&mut transaction, &held, now)
            .await?
    );
    transaction.commit().await?;
    let claimed = store
        .claim("worker-a", &["lease.check"], now, Duration::from_secs(60))
        .await?
        .expect("job claimed");
    let deadline = claimed.locked_until.expect("lease deadline");
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut transaction, &held, now)
            .await?
    );
    for other in [
        JobLease::new(job.id, "worker-b", 1),
        JobLease::new(job.id, "worker-a", 2),
        JobLease::new(uuid::Uuid::new_v4(), "worker-a", 1),
    ] {
        assert!(
            !store
                .check_lease_held_in_transaction(&mut transaction, &other, now)
                .await?
        );
    }
    for expired in [deadline, deadline + SignedDuration::from_secs(1)] {
        assert!(
            !store
                .check_lease_held_in_transaction(&mut transaction, &held, expired)
                .await?
        );
        assert!(
            !store
                .complete_lease_in_transaction(&mut transaction, &held, expired)
                .await?
        );
    }
    assert!(matches!(
        store
            .check_lease_held_in_transaction(&mut transaction, &JobLease::new(job.id, "", 1), now)
            .await,
        Err(StoreError::InvalidInput(_))
    ));
    transaction.commit().await?;
    assert_eq!(
        status(&pool, job.id).await?,
        "running",
        "checking does not complete the job"
    );
    assert!(store.request_cancellation(job.id, now).await?);
    let mut transaction = pool.begin().await?;
    assert!(
        !store
            .check_lease_held_in_transaction(&mut transaction, &held, now)
            .await?
    );
    assert!(
        !store
            .complete_lease_in_transaction(&mut transaction, &held, now)
            .await?
    );
    transaction.commit().await?;
    assert!(store.cancel(&held, now).await?);
    assert_completed_job_has_no_lease(&store, &pool).await?;
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn assert_completed_job_has_no_lease(
    store: &PostgresJobStore,
    pool: &PgPool,
) -> Result<(), Box<dyn Error>> {
    let completed = store
        .enqueue(NewJob::new("lease.completed", json!({}), 3))
        .await?
        .job;
    let now = Timestamp::now();
    store
        .claim(
            "worker-a",
            &["lease.completed"],
            now,
            Duration::from_secs(60),
        )
        .await?
        .expect("job claimed");
    assert!(
        store
            .complete(&JobLease::new(completed.id, "worker-a", 1), now)
            .await?
    );
    let mut transaction = pool.begin().await?;
    assert!(
        !store
            .check_lease_held_in_transaction(
                &mut transaction,
                &JobLease::new(completed.id, "worker-a", 1),
                now
            )
            .await?
    );
    transaction.commit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_lease_renews_while_a_transaction_that_checked_it_is_open()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (lease, now) = claimed_lease(&store, "lease.renewed").await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut transaction, &lease, now)
            .await?
    );

    let after_first_lease = now + SignedDuration::try_from(CHECKED_LEASE * 3 / 2)?;
    let renewed_at = now + SignedDuration::try_from(CHECKED_LEASE / 2)?;
    assert!(
        tokio::time::timeout(
            LOCK_WAIT_LIMIT,
            store.heartbeat(&lease, CHECKED_LEASE * 2, renewed_at)
        )
        .await
        .expect("the renewal does not wait for the open transaction")?
    );
    assert!(
        store
            .complete_lease_in_transaction(&mut transaction, &lease, after_first_lease)
            .await?
    );
    transaction.commit().await?;
    assert_eq!(status(&pool, lease.job_id).await?, "completed");
    pool.close().await;
    drop(fixture);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_transaction_that_checked_its_lease_loses_to_a_cancellation_or_a_later_claim()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool, store) = fixture().await?;
    let (cancelled, now) = claimed_lease(&store, "lease.cancelled").await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut transaction, &cancelled, now)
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

    let (expired, now) = claimed_lease(&store, "lease.reclaimed").await?;
    let mut transaction = pool.begin().await?;
    assert!(
        store
            .check_lease_held_in_transaction(&mut transaction, &expired, now)
            .await?
    );
    let later = now + SignedDuration::try_from(CHECKED_LEASE)?;
    let reclaimed = store
        .claim("worker-b", &["lease.reclaimed"], later, CHECKED_LEASE)
        .await?
        .expect("an expired lease can be claimed while its old holder works");
    assert_eq!(reclaimed.attempts, 2);
    assert!(
        !store
            .complete_lease_in_transaction(&mut transaction, &expired, now)
            .await?,
        "the first attempt no longer owns the job, even by a slow clock"
    );
    transaction.rollback().await?;
    assert!(
        store
            .complete(&JobLease::of(&reclaimed, "worker-b"), later)
            .await?
    );
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn claimed_lease(
    store: &PostgresJobStore,
    kind: &str,
) -> Result<(JobLease, Timestamp), Box<dyn Error>> {
    store.enqueue(NewJob::new(kind, json!({}), 3)).await?;
    let now = Timestamp::now();
    let claimed = store
        .claim("worker-a", &[kind], now, CHECKED_LEASE)
        .await?
        .expect("job claimed");
    Ok((JobLease::of(&claimed, "worker-a"), now))
}

async fn fixture()
-> Result<(baukit_test::PostgresTestContainer, PgPool, PostgresJobStore), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresJobStore::new(pool.clone());
    Ok((fixture, pool, store))
}

async fn status(pool: &PgPool, job_id: uuid::Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
        .bind(job_id)
        .fetch_one(pool)
        .await
}

async fn keyed_job(
    store: &PostgresJobStore,
    pool: &PgPool,
    kind: &str,
    key: &str,
    lifecycle: &str,
) -> Result<uuid::Uuid, Box<dyn Error>> {
    let job = store
        .enqueue(NewJob::new(kind, json!({}), 3).idempotency_key(key))
        .await?
        .job;
    let now = Timestamp::now();
    sqlx::query(
        "UPDATE job_outbox SET status = $2, locked_by = CASE WHEN $2 = 'running' THEN 'cancel-worker' END, locked_until = CASE WHEN $2 = 'running' THEN $3 END, failure_reason = CASE WHEN $2 = 'failed' THEN 'permanent' END, updated_at = $4 WHERE id = $1",
    ).bind(job.id).bind(lifecycle).bind((now + SignedDuration::from_mins(5)).to_sqlx()).bind(now.to_sqlx()).execute(pool).await?;
    Ok(job.id)
}

async fn job_state(pool: &PgPool, job_id: uuid::Uuid) -> Result<serde_json::Value, sqlx::Error> {
    sqlx::query_scalar("SELECT to_jsonb(job_outbox) FROM job_outbox WHERE id = $1")
        .bind(job_id)
        .fetch_one(pool)
        .await
}
