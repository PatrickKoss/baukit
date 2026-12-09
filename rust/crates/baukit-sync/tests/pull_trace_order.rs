#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! A traced pull that waits on an erasure's `FOR UPDATE` must not hold the
//! in-process lock that orders `Begin` against `WriteOne`, or every traced
//! write of the process waits behind it.
use std::{error::Error, path::PathBuf, time::Duration};

use baukit_sync::{
    pull::PullCursor,
    trace::{PullIsolation, SyncTrace},
};
use baukit_trace::{SelectedTraceSink, TraceRun};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const WRITE_DEADLINE: Duration = Duration::from_secs(5);
const WAIT_POLL: Duration = Duration::from_millis(50);
const WAIT_POLLS: u32 = 200;

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_pull_blocked_by_an_erasure_does_not_stall_other_writes() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let erased = create_owner(&pool).await?;
    let other = create_owner(&pool).await?;
    let dir = std::env::temp_dir().join(format!("pull-trace-order-{}", Uuid::new_v4()));
    let trace = SyncTrace::from_sink(SelectedTraceSink::from_dir(
        Some(dir.as_os_str()),
        TraceRun::new("pull_trace_order", 1)?,
    ));

    let mut erase = pool.begin().await?;
    sqlx::query("SELECT 1 FROM sync_revisions WHERE owner_id = $1 FOR UPDATE")
        .bind(erased)
        .execute(&mut *erase)
        .await?;

    let mut pull = pool.begin().await?;
    let pulling = trace.open_pull_window(
        &mut pull,
        erased,
        PullCursor::START,
        None,
        PullIsolation::ReadCommitted,
    );
    let writing = async {
        wait_for_lock_wait(&pool).await?;
        let mut write = pool.begin().await?;
        let revision = baukit_sync::next_revision(&mut write, other).await?;
        let committed = tokio::time::timeout(
            WRITE_DEADLINE,
            trace.commit_write(write, other, revision, &[]),
        )
        .await;
        erase.rollback().await?;
        committed.map_err(|_| "the write waited on the blocked pull")??;
        Ok::<(), TestError>(())
    };
    let (window, written) = tokio::join!(pulling, writing);
    written?;
    window?;
    pull.rollback().await?;
    trace.finish().await?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

async fn wait_for_lock_wait(pool: &PgPool) -> Result<(), TestError> {
    for _ in 0..WAIT_POLLS {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
    Err("the pull never waited on the erasure's lock".into())
}

async fn create_owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    baukit_sync::ensure_owner(&mut transaction, owner).await?;
    transaction.commit().await?;
    Ok(owner)
}
