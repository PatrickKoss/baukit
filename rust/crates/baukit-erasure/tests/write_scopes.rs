//! Several fenced writes of one request, and writes that no request asked for.

use crate::{operator_requeue::WORKER, postgres_database, worker_log::claimed};

use baukit_erasure::{
    ErasureError, ErasureHashKeys, PostgresErasureStore, SystemWrites, WriteFence,
    begin_fenced_write,
    test_support::{started_hash_keys, test_root_key},
    try_begin_fenced_write, try_begin_fenced_write_or, with_system_writes, with_write_fence,
};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler, JobLease};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{error::Error, time::Duration};

type TestResult = Result<(), Box<dyn Error>>;

const LOCK_POLL: Duration = Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;
const SELF_WAIT: &str = "a fenced write waits for another open fenced write of the same request; \
     end that one first or pass its connection, otherwise the request waits for itself until \
     lock_timeout";

fn alice(store: &PostgresErasureStore) -> WriteFence {
    WriteFence::new(store.clone(), "alice", Some(Timestamp::now()))
}

pub(crate) async fn someone_waits_for_a_lock(pool: &PgPool) -> TestResult {
    for _ in 0..LOCK_POLLS {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await?;
        if waiting {
            return Ok(());
        }
        tokio::time::sleep(LOCK_POLL).await;
    }
    Err("nobody waits for a lock".into())
}

async fn second_write_waits(pool: &PgPool) -> TestResult {
    tokio::select! {
        write = begin_fenced_write(pool) => {
            write?;
            Err("the write got the lock".into())
        }
        waiting = someone_waits_for_a_lock(pool) => waiting,
    }
}

/// A pool on which every statement fails with [`sqlx::Error::PoolClosed`].
async fn closed_pool() -> Result<PgPool, sqlx::Error> {
    let pool = PgPool::connect_lazy("postgres://localhost/unused")?;
    pool.close().await;
    Ok(pool)
}

fn unopened_store(pool: &PgPool) -> Result<PostgresErasureStore, Box<dyn Error>> {
    let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    Ok(PostgresErasureStore::new(pool.clone(), keys))
}

fn asked_the_pool<T>(write: &Result<T, ErasureError>) -> bool {
    matches!(write, Err(ErasureError::Database(sqlx::Error::PoolClosed)))
}

#[tokio::test]
async fn a_write_outside_every_scope_fails_before_a_statement() -> TestResult {
    let pool = closed_pool().await?;
    assert!(matches!(
        begin_fenced_write(&pool).await,
        Err(ErasureError::NoWriteFence)
    ));
    assert!(matches!(
        try_begin_fenced_write(&pool).await,
        Err(ErasureError::NoWriteFence)
    ));
    let fallback = alice(&unopened_store(&pool)?);
    assert!(asked_the_pool(&try_begin_fenced_write_or(&fallback).await));
    Ok(())
}

#[tokio::test]
async fn a_write_on_another_task_has_no_fence() -> TestResult {
    let pool = closed_pool().await?;
    let fence = alice(&unopened_store(&pool)?);
    let spawned = with_write_fence(fence.clone(), async {
        let pool = pool.clone();
        tokio::spawn(async move { begin_fenced_write(&pool).await }).await
    });
    assert!(matches!(spawned.await?, Err(ErasureError::NoWriteFence)));
    let scoped = with_write_fence(fence.clone(), async {
        let pool = pool.clone();
        tokio::spawn(with_write_fence(fence, async move {
            begin_fenced_write(&pool).await
        }))
        .await
    });
    assert!(asked_the_pool(&scoped.await?));
    Ok(())
}

#[tokio::test]
async fn the_fence_wins_over_system_writes_in_both_orders() -> TestResult {
    let fenced = closed_pool().await?;
    let system = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let fence = alice(&unopened_store(&fenced)?);
    let inner_system = with_write_fence(
        fence.clone(),
        with_system_writes(begin_fenced_write(&system)),
    );
    assert!(asked_the_pool(&inner_system.await));
    let inner_fence = with_system_writes(with_write_fence(fence, begin_fenced_write(&system)));
    assert!(asked_the_pool(&inner_fence.await));
    let only_system = with_system_writes(begin_fenced_write(&fenced));
    assert!(asked_the_pool(&only_system.await));
    Ok(())
}

#[tokio::test]
async fn try_begin_fenced_write_or_uses_active_fence_and_fallback_in_system_writes() -> TestResult {
    let expected = closed_pool().await?;
    let unused = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let active = alice(&unopened_store(&expected)?);
    let fallback_unused = alice(&unopened_store(&unused)?);
    let under_fence = with_write_fence(active, try_begin_fenced_write_or(&fallback_unused));
    assert!(asked_the_pool(&under_fence.await));

    let fallback = alice(&unopened_store(&expected)?);
    let under_system = with_system_writes(try_begin_fenced_write_or(&fallback));
    assert!(asked_the_pool(&under_system.await));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_request_that_waits_for_its_own_write_is_named_in_the_log() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    let capture = TraceCapture::install();
    with_write_fence(alice(&store), async {
        let first = begin_fenced_write(&pool).await?;
        second_write_waits(&pool).await?;
        first.commit().await?;
        begin_fenced_write(&pool).await?.commit().await?;
        Ok::<_, Box<dyn Error>>(())
    })
    .await?;
    let line = capture.log_line(SELF_WAIT).ok_or("no warning")?;
    assert_eq!(line["level"], "WARN");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_guarded_transaction_of_the_request_counts_as_its_own_write() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    let capture = TraceCapture::install();
    with_write_fence(alice(&store), async {
        let _first = store
            .begin_guarded_write("alice", Some(Timestamp::now()))
            .await?;
        second_write_waits(&pool).await?;
        Ok::<_, Box<dyn Error>>(())
    })
    .await?;
    assert!(capture.log_line(SELF_WAIT).is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn waiting_for_another_request_is_no_self_wait() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    let capture = TraceCapture::install();
    let other = with_write_fence(alice(&store), begin_fenced_write(&pool)).await?;
    with_write_fence(alice(&store), async { second_write_waits(&pool).await }).await?;
    other.commit().await?;
    assert_eq!(capture.log_line(SELF_WAIT), None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn another_request_on_a_connection_this_one_used_is_no_self_wait() -> TestResult {
    let (container, pool, store) = postgres_database::database().await?;
    let one_connection = PgPoolOptions::new()
        .max_connections(1)
        .connect(container.connection_url())
        .await?;
    let on_it = PostgresErasureStore::new(one_connection.clone(), started_hash_keys(&pool).await?);
    let capture = TraceCapture::install();
    with_write_fence(alice(&store), async {
        let now = Some(Timestamp::now());
        let own = on_it.begin_guarded_write("alice", now).await?;
        own.commit().await?;
        let other = tokio::spawn({
            let on_it = on_it.clone();
            async move { on_it.begin_guarded_write("alice", now).await }
        });
        let other = other.await??;
        second_write_waits(&pool).await?;
        other.commit().await?;
        Ok::<_, Box<dyn Error>>(())
    })
    .await?;
    assert_eq!(capture.log_line(SELF_WAIT), None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_try_never_waits_for_the_subject_lock() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    with_write_fence(alice(&store), async {
        let first = begin_fenced_write(&pool).await?;
        let busy = tokio::time::timeout(Duration::from_secs(5), try_begin_fenced_write(&pool));
        assert!(busy.await??.is_none());
        first.commit().await?;
        let free = try_begin_fenced_write(&pool).await?.ok_or("lock is free")?;
        free.commit().await?;
        Ok::<_, Box<dyn Error>>(())
    })
    .await?;
    let system = with_system_writes(try_begin_fenced_write(&pool)).await?;
    system.ok_or("no lock to wait for")?.commit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erased_subject_stays_known_after_a_later_login() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    let mut erasure = pool.begin().await?;
    assert!(!store.lock_and_check_erased(&mut erasure, "alice").await?);
    store.fence_subject(&mut erasure, "alice").await?;
    let check = tokio::spawn({
        let (pool, store) = (pool.clone(), store.clone());
        async move {
            let mut write = pool.begin().await?;
            store.lock_and_check_erased(&mut write, "alice").await
        }
    });
    someone_waits_for_a_lock(&pool).await?;
    erasure.commit().await?;
    assert!(check.await??);
    let later = Timestamp::now() + SignedDuration::from_hours(1);
    store
        .begin_guarded_write("alice", Some(later))
        .await?
        .commit()
        .await?;
    let mut write = pool.begin().await?;
    assert!(store.lock_and_check_erased(&mut write, "alice").await?);
    assert!(!store.lock_and_check_erased(&mut write, "bob").await?);
    Ok(())
}

struct WritingJobs {
    pool: PgPool,
}

impl JobHandler for WritingJobs {
    fn job_types(&self) -> &'static [&'static str] {
        &["items.write"]
    }

    fn finishes_despite_cancellation(&self, job_type: &str) -> bool {
        job_type == "items.write"
    }

    async fn handle(&self, _: &ClaimedJob, _: JobCancellation) -> Result<(), JobError> {
        let write = begin_fenced_write(&self.pool)
            .await
            .map_err(|error| JobError::permanent("no_write").log_cause(&error))?;
        write
            .commit()
            .await
            .map_err(|error| JobError::retryable("no_commit").log_cause(&error))
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_job_writes_only_with_the_scope_of_its_handler() -> TestResult {
    let (_container, pool, _erasure, job) = claimed().await?;
    let cancellation = || JobCancellation::detached(JobLease::of(&job, WORKER));
    let jobs = WritingJobs { pool };
    assert!(jobs.handle(&job, cancellation()).await.is_err());

    let jobs = SystemWrites::new(jobs);
    jobs.handle(&job, cancellation()).await?;
    assert_eq!(jobs.job_types(), ["items.write"]);
    assert!(jobs.finishes_despite_cancellation("items.write"));
    assert!(!jobs.finishes_despite_cancellation("other"));
    Ok(())
}
