use std::{
    collections::BTreeSet,
    error::Error,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use baukit_core::maintenance::PurgeBatch;
use baukit_jobs::{JobLease, JobStatus, MemoryJobStore};
use baukit_telemetry::testing::TraceCapture;
use metrics_exporter_prometheus::PrometheusBuilder;

use super::*;

const BATCH: u64 = 10;
const LEASE: Duration = Duration::from_secs(60);

struct FakeTables(BTreeSet<&'static str>);

impl Tables for FakeTables {
    async fn has_table(&self, table: &str) -> Result<bool, PurgeError> {
        Ok(self.0.contains(table))
    }
}

struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

fn rows(table: &'static str, expired: u64) -> Purges {
    let left = Arc::new(AtomicU64::new(expired));
    Purges::new().with(table, move |_| {
        let left = Arc::clone(&left);
        async move {
            let deleted = left.load(Ordering::SeqCst).min(BATCH);
            left.fetch_sub(deleted, Ordering::SeqCst);
            Ok::<_, std::io::Error>(PurgeBatch {
                deleted,
                more: deleted == BATCH,
                findings: 0,
            })
        }
    })
}

#[derive(Debug)]
struct StoreFailed(std::io::Error);

impl std::fmt::Display for StoreFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("store failed")
    }
}

impl Error for StoreFailed {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

fn broken(table: &'static str) -> Purges {
    Purges::new().with(table, |_| async {
        Err::<PurgeBatch, _>(StoreFailed(std::io::Error::other("connection lost")))
    })
}

fn one_finding_per_batch(table: &'static str, batches: u64) -> Purges {
    let left = Arc::new(AtomicU64::new(batches));
    Purges::new().with(table, move |_| {
        let left = left.fetch_sub(1, Ordering::SeqCst) - 1;
        async move {
            Ok::<_, std::io::Error>(PurgeBatch {
                deleted: 1,
                more: left > 0,
                findings: 1,
            })
        }
    })
}

fn maintenance(purges: Purges) -> Maintenance<FakeTables> {
    let tables = FakeTables(["sessions", "broken", "tokens"].into());
    Maintenance::new(tables, purges)
}

fn purged(table: &'static str, deleted: u64, outcome: PurgeOutcome) -> PurgedTable {
    PurgedTable {
        table,
        deleted,
        findings: 0,
        outcome,
    }
}

#[tokio::test(start_paused = true)]
async fn a_batch_without_an_answer_leaves_the_others_running() {
    let silent = Purges::new().with("sessions", |_| {
        std::future::pending::<Result<PurgeBatch, std::io::Error>>()
    });
    let maintenance = maintenance(silent.with_all(rows("tokens", 3)));

    let report = maintenance.run(&SystemClock, || false).await;

    assert_eq!(
        report.tables(),
        [
            purged("sessions", 0, PurgeOutcome::Failed),
            purged("tokens", 3, PurgeOutcome::Success),
        ]
    );
}

#[tokio::test]
async fn a_failed_purge_leaves_the_others_running() {
    let maintenance = maintenance(
        rows("sessions", 25)
            .with_all(broken("broken"))
            .with_all(rows("not_migrated", 5))
            .with_all(rows("tokens", 3)),
    );

    let report = maintenance.run(&SystemClock, || false).await;

    assert_eq!(
        report.tables(),
        [
            purged("sessions", 25, PurgeOutcome::Success),
            purged("broken", 0, PurgeOutcome::Failed),
            purged("not_migrated", 0, PurgeOutcome::Absent),
            purged("tokens", 3, PurgeOutcome::Success),
        ]
    );
    assert!(!report.is_complete());
}

#[tokio::test]
async fn a_second_run_deletes_nothing() {
    let maintenance = maintenance(rows("sessions", 25));
    maintenance.run(&SystemClock, || false).await;

    let report = maintenance.run(&SystemClock, || false).await;

    assert_eq!(
        report.tables(),
        [purged("sessions", 0, PurgeOutcome::Success)]
    );
    assert!(report.is_complete());
}

#[tokio::test]
async fn cancellation_stops_between_batches() {
    let asked = Mutex::new(0);
    let report = maintenance(rows("sessions", 25).with_all(rows("tokens", 3)))
        .run(&SystemClock, || {
            let mut asked = asked.lock().unwrap();
            *asked += 1;
            *asked > 2
        })
        .await;

    assert_eq!(
        report.tables(),
        [
            purged("sessions", BATCH, PurgeOutcome::Cancelled),
            purged("tokens", 0, PurgeOutcome::Cancelled),
        ]
    );
    assert!(!report.is_complete());
}

#[test]
fn each_table_reports_its_count_and_outcome() -> Result<(), Box<dyn Error>> {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let maintenance = maintenance(rows("sessions", 25).with_all(broken("broken")));

    metrics::with_local_recorder(&recorder, || {
        runtime.block_on(maintenance.run(&SystemClock, || false));
    });

    let scrape = handle.render();
    for line in [
        r#"maintenance_deleted_rows_total{table="sessions"} 25"#,
        r#"maintenance_purges_total{table="sessions",outcome="success"} 1"#,
        r#"maintenance_purges_total{table="broken",outcome="failed"} 1"#,
    ] {
        assert!(scrape.contains(line), "{line} is missing in\n{scrape}");
    }
    Ok(())
}

async fn run_slot(
    purges: Purges,
) -> Result<(Result<(), JobError>, MemoryJobStore, Timestamp), Box<dyn Error>> {
    let now: Timestamp = "2026-03-01T06:00:00Z".parse()?;
    let store = MemoryJobStore::new();
    let job = MaintenanceJob::new(maintenance(purges), store.clone())
        .map_err(|error| format!("{error:?}"))?
        .with_clock(FixedClock(now));
    job.enqueue_initial(now).await?;
    let claimed = store
        .claim("worker", &[MAINTENANCE_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no maintenance slot was due")?;
    let cancellation = JobCancellation::detached(JobLease::of(&claimed, "worker"));
    let handled = job.handle(&claimed, cancellation).await;
    if handled.is_ok() {
        store
            .complete(&JobLease::of(&claimed, "worker"), now)
            .await?;
    }
    Ok((handled, store, now))
}

#[tokio::test]
async fn a_complete_run_schedules_the_next_day() -> Result<(), Box<dyn Error>> {
    let (handled, store, now) = run_slot(rows("sessions", 1)).await?;

    assert!(handled.is_ok());
    let tomorrow = now + Duration::from_secs(24 * 60 * 60);
    let next = store
        .claim("worker", &[MAINTENANCE_JOB_TYPE], tomorrow, LEASE)
        .await?
        .ok_or("no slot for the next day")?;
    assert_eq!(next.status, JobStatus::Running);
    assert_eq!(next.payload["slot"], "2026-03-02T00:00:00Z");
    Ok(())
}

#[tokio::test]
async fn a_run_with_a_failed_purge_is_retried() -> Result<(), Box<dyn Error>> {
    let (handled, ..) = run_slot(broken("broken").with_all(rows("tokens", 1))).await?;

    assert!(handled.is_err_and(|error| error.is_retryable()));
    Ok(())
}

#[tokio::test]
async fn findings_add_up_and_do_not_fail_the_job() -> Result<(), Box<dyn Error>> {
    let report = maintenance(one_finding_per_batch("tokens", 2).with_all(rows("sessions", 1)))
        .run(&SystemClock, || false)
        .await;

    assert!(report.is_complete());
    assert_eq!(report.findings(), 2);
    let lines: Vec<_> = report.tables().iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "tokens: success, 2 rows deleted, 2 findings",
            "sessions: success, 1 rows deleted",
        ]
    );
    let (handled, ..) = run_slot(one_finding_per_batch("tokens", 1)).await?;
    assert!(handled.is_ok(), "a retry would find the same problems");
    Ok(())
}

#[tokio::test]
async fn a_failed_purge_logs_the_cause_below_its_error() -> Result<(), Box<dyn Error>> {
    let capture = TraceCapture::install();

    maintenance(broken("broken"))
        .run(&SystemClock, || false)
        .await;

    let line = capture.log_line("purge failed").ok_or("no log line")?;
    assert!(
        line.to_string().contains("store failed: connection lost"),
        "{line}"
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_purge_logs_no_value_of_a_row() {
    let value = "a private note";
    let failing = Purges::new().with("tokens", move |_| async move {
        Err::<PurgeBatch, _>(baukit_test::rejected_value_error(value))
    });
    let capture = TraceCapture::install();
    maintenance(failing).run(&SystemClock, || false).await;
    baukit_test::assert_failure_logged_once(&capture, value);
}

#[tokio::test]
async fn a_next_slot_that_is_not_enqueued_logs_its_cause_once() -> Result<(), Box<dyn Error>> {
    let now: Timestamp = "2026-03-01T06:00:00Z".parse()?;
    let slots = MemoryJobStore::new();
    let pool = PgPool::connect_lazy("postgres://localhost/closed")?;
    pool.close().await;
    let job = MaintenanceJob::new(
        maintenance(rows("sessions", 1)),
        baukit_jobs::PostgresJobStore::new(pool),
    )?
    .with_clock(FixedClock(now));
    job.recurring().enqueue_initial(&slots, now).await?;
    let claimed = slots
        .claim("worker", &[MAINTENANCE_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no maintenance slot was due")?;
    let cancellation = JobCancellation::detached(JobLease::of(&claimed, "worker"));
    let capture = TraceCapture::install();

    let handled = job.handle(&claimed, cancellation).await;

    assert!(handled.is_err_and(|error| error.to_string() == "next_slot_not_enqueued"));
    let lines = capture.log_lines();
    let causes = lines
        .iter()
        .filter(|line| line.to_string().contains("closed pool"))
        .count();
    assert_eq!(causes, 1, "{lines:#?}");
    Ok(())
}
