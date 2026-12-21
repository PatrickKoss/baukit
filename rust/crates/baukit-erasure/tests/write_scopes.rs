//! Several fenced writes of one request, and writes that no request asked for.

use crate::postgres_database;

use baukit_erasure::{
    PostgresErasureStore, WriteFence, begin_fenced_write, try_begin_fenced_write, with_write_fence,
};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use std::{error::Error, time::Duration};

type TestResult = Result<(), Box<dyn Error>>;

const LOCK_WAIT: Duration = Duration::from_millis(300);
const SELF_WAIT: &str = "a fenced write waits for another open fenced write of the same request; \
     end that one first or pass its connection, otherwise the request waits for itself until \
     lock_timeout";

fn alice(store: &PostgresErasureStore) -> WriteFence {
    WriteFence::new(store.clone(), "alice", Some(Timestamp::now()))
}

async fn second_write_waits(pool: &PgPool) -> bool {
    tokio::time::timeout(LOCK_WAIT, begin_fenced_write(pool))
        .await
        .is_err()
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_request_that_waits_for_its_own_write_is_named_in_the_log() -> TestResult {
    let (_container, pool, store) = postgres_database::database().await?;
    let capture = TraceCapture::install();
    with_write_fence(alice(&store), async {
        let first = begin_fenced_write(&pool).await?;
        assert!(second_write_waits(&pool).await);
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
        assert!(second_write_waits(&pool).await);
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
    with_write_fence(alice(&store), async {
        assert!(second_write_waits(&pool).await);
    })
    .await;
    other.commit().await?;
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
    let outside = try_begin_fenced_write(&pool).await?.ok_or("no scope")?;
    outside.commit().await?;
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
    tokio::time::sleep(LOCK_WAIT).await;
    assert!(!check.is_finished(), "the check must wait for the erasure");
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
