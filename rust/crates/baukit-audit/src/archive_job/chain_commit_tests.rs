//! Docker-gated tests of a run that loses its connection in the commit of its last transaction. It does not
//! know what the server did.

use std::time::Duration;

use baukit_core::clock::SystemClock;
use baukit_test::CuttableLink;
use sqlx::{PgPool, Row as _};
use tokio::{task::JoinHandle, time::sleep};

use super::*;
use crate::{
    MemoryArchiveStore,
    archive_job::{
        fixture::{Fixture, TestResult, main_of},
        limits::BATCH_ROWS,
    },
};

/// The commit of a stored segment waits while the test holds this lock.
const HOLD_THE_COMMIT: &str = "\
    CREATE FUNCTION wait_in_commit() RETURNS trigger LANGUAGE plpgsql AS $$ \
    BEGIN PERFORM pg_advisory_xact_lock_shared(1); RETURN NULL; END; $$; \
    CREATE CONSTRAINT TRIGGER wait_in_commit AFTER UPDATE ON baukit_audit_archive_segments \
      DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.status = 'stored') \
      EXECUTE FUNCTION wait_in_commit()";

type Run = JoinHandle<Result<ChainOutcome, AuditArchiveError>>;

/// Starts a run over `pool` and returns the process of the server that waits in its commit.
async fn run_into_its_commit(
    fixture: &Fixture,
    pool: PgPool,
    key: ChainKey,
    store: MemoryArchiveStore,
) -> Result<(Run, i32), Box<dyn std::error::Error>> {
    let tables = ArchiveTables::open(pool).await?;
    let run = tokio::spawn(async move {
        let stores = ArchiveStores::One(store);
        archive_batch(&tables, &stores, &SystemClock, &key, BATCH_ROWS).await
    });
    loop {
        let waiting = sqlx::query(
            "SELECT pid FROM pg_stat_activity WHERE datname = current_database() \
             AND wait_event_type = 'Lock' AND wait_event = 'advisory' AND query = 'COMMIT'",
        )
        .fetch_optional(&fixture.pool)
        .await?;
        if let Some(row) = waiting {
            return Ok((run, row.try_get("pid")?));
        }
        if run.is_finished() {
            return Err(format!("the run ended before its commit: {:?}", run.await?).into());
        }
        sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_commit_that_the_server_ended_leaves_all_entries_for_the_next_run() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    sqlx::raw_sql(HOLD_THE_COMMIT)
        .execute(&fixture.pool)
        .await?;
    let mut holder = fixture.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(1)")
        .execute(&mut *holder)
        .await?;

    let (run, backend) =
        run_into_its_commit(&fixture, fixture.pool.clone(), key.clone(), store.clone()).await?;
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(backend)
        .execute(&fixture.pool)
        .await?;
    assert!(run.await?.is_err());
    holder.rollback().await?;

    assert_eq!(fixture.statuses().await?, ["abandoned"]);
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 0);
    let stores = ArchiveStores::One(store.clone());
    let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert_eq!(next, ChainOutcome::Stored(4));
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_commit_whose_answer_got_lost_stored_the_segment_once() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    sqlx::raw_sql(HOLD_THE_COMMIT)
        .execute(&fixture.pool)
        .await?;
    let mut holder = fixture.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(1)")
        .execute(&mut *holder)
        .await?;

    let link = CuttableLink::open(fixture.url()).await?;
    let (run, _) = run_into_its_commit(
        &fixture,
        link.pool_of_one().await?,
        key.clone(),
        store.clone(),
    )
    .await?;
    link.cut();
    holder.rollback().await?;
    while fixture.statuses().await? != ["stored"] {
        sleep(Duration::from_millis(10)).await;
    }
    run.abort();

    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    let stores = ArchiveStores::One(store.clone());
    let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert_eq!(next, ChainOutcome::Nothing);
    assert_eq!(fixture.statuses().await?, ["abandoned", "stored"]);
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}
