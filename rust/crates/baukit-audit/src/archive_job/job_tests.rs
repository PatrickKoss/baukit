//! Docker-gated tests of the job, run by a real worker.

use std::sync::Arc;

use baukit_core::rng::Rng;
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

use super::*;
use crate::archive_job::{
    activity_fixture::{ActivityFixture, OWNER},
    fixture::{OLD_DAYS, SlowClock, TestResult, main_of, objects},
    limits::{ARCHIVE_TIME, VERIFY_TIME},
};

const WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);

/// Takes the whole retry delay, so no second attempt starts while the test stops the worker.
struct WholeDelay;

impl Rng for WholeDelay {
    fn next_u64(&mut self) -> u64 {
        u64::MAX
    }
}

/// The runs by result, the broken chains, the age of the oldest due entry, the time of both gauges, and whether
/// the stores were claimed or refused.
#[derive(Debug, Default, PartialEq)]
struct Metrics {
    runs: Vec<(String, u64)>,
    broken: Option<f64>,
    oldest: Option<f64>,
    broken_at: Option<f64>,
    oldest_at: Option<f64>,
    claimed: bool,
    refused: bool,
}

/// Runs the job until its first attempt is over.
async fn run_once(fixture: &ActivityFixture) -> Result<Metrics, Box<dyn std::error::Error>> {
    run_with(fixture, SystemClock).await
}

/// Runs the job with `clock` until its first attempt that is not deferred is over.
async fn run_with(
    fixture: &ActivityFixture,
    clock: impl Clock + Clone,
) -> Result<Metrics, Box<dyn std::error::Error>> {
    let pool = &fixture.base.pool;
    fixture.base.add_jobs().await?;
    let store = PostgresJobStore::new(pool.clone());
    let chains = fixture.base.archive(fixture.stores.clone()).await?;
    let job = AuditArchiveJob::new(chains, store.clone())?
        .with_activity(fixture.archive().await?)
        .with_clock(clock);
    job.enqueue_initial(Timestamp::now()).await?;
    let recurring = job.recurring();
    let config = WorkerConfig {
        poll_interval: POLL,
        retry_initial: WAIT * 2,
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(Arc::new(store), Arc::new(job), config)?
        .with_recurring(recurring)?
        .with_jitter(WholeDelay);
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = tokio::spawn(runner.run(shutdown.clone()));
    let ended = tokio::time::timeout(WAIT, async {
        let mut ended = false;
        while !ended {
            tokio::time::sleep(POLL).await;
            ended = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM job_outbox \
                 WHERE status = 'succeeded' OR last_error IS NOT NULL)",
            )
            .fetch_one(pool)
            .await?;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await;
    shutdown.trigger();
    worker.await??;
    ended??;
    let mut found = Metrics::default();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        match (key.key().name(), value) {
            (ARCHIVE_RUNS_METRIC, DebugValue::Counter(count)) => {
                let result = key.key().labels().map(|label| label.value().to_owned());
                found.runs.extend(result.map(|result| (result, count)));
            }
            (ARCHIVE_BROKEN_CHAINS_METRIC, DebugValue::Gauge(value)) => {
                found.broken = Some(value.into_inner());
            }
            (ARCHIVE_OLDEST_DUE_METRIC, DebugValue::Gauge(value)) => {
                found.oldest = Some(value.into_inner());
            }
            (ARCHIVE_LAST_VERIFIED_METRIC, DebugValue::Gauge(value)) => {
                found.broken_at = Some(value.into_inner());
            }
            (ARCHIVE_OLDEST_DUE_UPDATED_METRIC, DebugValue::Gauge(value)) => {
                found.oldest_at = Some(value.into_inner());
            }
            (ARCHIVE_CLAIMED_METRIC, _) => found.claimed = true,
            (ARCHIVE_REFUSED_METRIC, _) => found.refused = true,
            _ => {}
        }
    }
    Ok(found)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_slot_archives_both_logs_and_schedules_the_next() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.base.mixed_chain("tenant-a").await?;
    fixture.record(OWNER, 1, OLD_DAYS).await?;

    let found = run_once(&fixture).await?;

    assert_eq!(found.runs, [("completed".to_owned(), 1)]);
    assert_eq!((found.broken, found.oldest), (Some(0.0), Some(0.0)));
    assert!(found.claimed && !found.refused);
    for at in [found.broken_at, found.oldest_at] {
        let age = Timestamp::now().as_duration().as_secs_f64() - at.ok_or("no time")?;
        assert!(age.abs() < 60.0, "{age}");
    }
    assert_eq!(fixture.base.rows(&main_of("tenant-a")?).await?.len(), 1);
    assert_eq!(fixture.hot().await?, 0);
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE status = 'pending'")
            .fetch_one(&fixture.base.pool)
            .await?;
    assert_eq!(pending, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_slot_without_the_store_fails_and_reports_the_age() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    let all = fixture.base.mixed_chain("tenant-a").await?;
    fixture.store.set_reachable(false);

    let found = run_once(&fixture).await?;

    assert_eq!(found.runs, [("failed".to_owned(), 1)]);
    assert!(found.oldest_at.is_some());
    let days = found.oldest.ok_or("no age")? / Duration::from_secs(86_400).as_secs_f64();
    assert!((119.0..121.0).contains(&days), "{days}");
    assert_eq!(fixture.base.rows(&main_of("tenant-a")?).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_broken_archive_is_counted_and_stops_no_other_step() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.base.mixed_chain("tenant-a").await?;
    let archive = fixture.base.archive(fixture.stores.clone()).await?;
    archive.archive_chains().await?;
    let headers = fixture.store.keys().into_iter();
    for object in headers.filter(|key| key.as_str().ends_with("headers")) {
        fixture.store.delete(&object).await?;
    }
    fixture.base.mixed_chain("tenant-b").await?;

    let found = run_once(&fixture).await?;

    assert_eq!(found.runs, [("completed".to_owned(), 1)]);
    assert_eq!(found.broken, Some(1.0));
    assert_eq!(fixture.base.rows(&main_of("tenant-b")?).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_slot_goes_on_until_no_entry_is_left() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    for tenant in ["tenant-a", "tenant-b", "tenant-c"] {
        fixture.base.mixed_chain(tenant).await?;
    }

    let found = run_with(&fixture, SlowClock::new(ARCHIVE_TIME / 6)).await?;

    assert_eq!(found.runs, [("completed".to_owned(), 1)]);
    assert_eq!((found.broken, found.oldest), (Some(0.0), Some(0.0)));
    let deferrals: i32 =
        sqlx::query_scalar("SELECT deferrals FROM job_outbox WHERE status = 'succeeded'")
            .fetch_one(&fixture.base.pool)
            .await?;
    assert!(deferrals > 0, "{deferrals}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_long_verification_leaves_time_to_archive_in_the_same_run() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    for tenant in ["tenant-a", "tenant-b", "tenant-c"] {
        fixture.base.mixed_chain(tenant).await?;
    }
    let archive = fixture.base.archive(fixture.stores.clone()).await?;
    archive.archive_chains().await?;
    fixture.base.mixed_chain("tenant-d").await?;

    let found = run_with(&fixture, SlowClock::new(VERIFY_TIME * 3 / 5)).await?;

    assert_eq!(found.runs, [("completed".to_owned(), 1)]);
    assert_eq!((found.broken, found.oldest), (Some(0.0), Some(0.0)));
    let checked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_archive_chains WHERE check_result = 'intact'",
    )
    .fetch_one(&fixture.base.pool)
    .await?;
    assert!(checked >= 3, "{checked}");
    assert_eq!(fixture.base.rows(&main_of("tenant-d")?).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_break_stays_counted_while_the_store_does_not_answer() -> TestResult {
    let fixture = ActivityFixture::new().await?;
    fixture.base.mixed_chain("tenant-a").await?;
    let archive = fixture.base.archive(fixture.stores.clone()).await?;
    archive.archive_chains().await?;
    for object in objects(&fixture.store) {
        fixture.store.delete(&object).await?;
    }
    assert_eq!(archive.verify_chains().await?.broken, 1);
    sqlx::query(
        "UPDATE baukit_audit_archive_chains SET checked_at = checked_at - interval '1 day'",
    )
    .execute(&fixture.base.pool)
    .await?;
    fixture.store.set_reachable(false);

    let found = run_once(&fixture).await?;

    let unread: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_archive_chains WHERE read_failed_at IS NOT NULL",
    )
    .fetch_one(&fixture.base.pool)
    .await?;
    assert_eq!(unread, 1);
    assert_eq!(found.runs, [("failed".to_owned(), 1)]);
    assert_eq!(found.broken, Some(1.0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_of_another_database_stops_the_job_and_a_moved_database_waits() -> TestResult {
    for (change, result) in [
        ("DELETE FROM baukit_audit_archive_owners", "failed"),
        (
            "UPDATE baukit_audit_archive_owners SET origin = 'another'",
            "waiting",
        ),
    ] {
        let fixture = ActivityFixture::new().await?;
        let archive = fixture.base.archive(fixture.stores.clone()).await?;
        archive.archive_chains().await?;
        let all = fixture.base.mixed_chain("tenant-a").await?;
        fixture.record(OWNER, 1, OLD_DAYS).await?;
        sqlx::query(change).execute(&fixture.base.pool).await?;

        let found = run_once(&fixture).await?;

        assert_eq!(found.runs, [(result.to_owned(), 1)]);
        assert_eq!(found.refused, result == "failed");
        assert!(!found.claimed);
        assert_eq!(fixture.base.rows(&main_of("tenant-a")?).await?, all);
        assert_eq!(fixture.hot().await?, 1);
    }
    Ok(())
}

#[test]
fn every_step_comes_first_in_one_of_four_attempts() {
    let firsts = [0, 1, 2, 3].map(|earlier| Step::order(earlier)[0]);
    assert_eq!(firsts, Step::order(0));
    assert_eq!(Step::order(4), Step::order(0));
}
