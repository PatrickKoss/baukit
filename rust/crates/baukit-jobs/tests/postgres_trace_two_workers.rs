#![cfg(all(test, feature = "trace-validation"))]
//! TV-E2: two workers on one queue, each with its own store and trace sink, as
//! two processes would run. The events that changed a row sit in
//! `baukit_trace_events`, the rest in each process's file. Merged by
//! `(seq, clock, node)`, they form one
//! JobLease trace per job; `seq` comes from `baukit_trace_seq` in the statement
//! that holds the row lock, and the Lamport clock rides on `tracestate`. Half
//! the jobs go in through `enqueue_in_transaction`, as the product api does.
//!
//! With `BAUKIT_TRACE_DIR` set the test writes the merge as
//! `JobLease/postgres_trace_two_workers-1.ndjson`, which must be accepted, and
//! a copy with one job's claim moved after its next event as
//! `JobLease/postgres_trace_two_workers_reordered_rejected_at_<N>.ndjson`.
//! `models/trace-check.sh` checks both in the `model-traces` gate step.

use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use baukit_jobs::{
    JobLease, JobStore as _, NewJob, PostgresJobStore, ReleaseReason, database_trace_lines,
};
use baukit_trace::{NdjsonFileSink, SelectedTraceSink, TRACE_DIR_ENV, TraceRun, TraceSink as _};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Barrier;

const KIND: &str = "two.workers";
const JOBS: usize = 12;
const MAX_ATTEMPTS: u32 = 3;
const LEASE: Duration = Duration::from_secs(30);
const TEST: &str = "postgres_trace_two_workers";

fn traced_store(
    pool: &PgPool,
    dir: &Path,
    process: &str,
) -> Result<PostgresJobStore, Box<dyn Error>> {
    let sink = NdjsonFileSink::new(dir, TraceRun::new(process, 1)?);
    Ok(PostgresJobStore::new(pool.clone()).with_trace_sink(SelectedTraceSink::File(sink)))
}

/// Claims until the queue is empty. Every third job's first attempt fails
/// with a retry, so later attempts may land on the other worker. Another third
/// is deferred once, so its next claim gets the same number. Each worker
/// holds its first claim at `both_claimed` until the other has one too, so one
/// worker cannot drain the queue before the other is scheduled.
async fn work(
    store: PostgresJobStore,
    worker: &'static str,
    both_claimed: Arc<Barrier>,
) -> Result<usize, String> {
    let mut handled = 0;
    loop {
        let claimed = store
            .claim(worker, &[KIND], Timestamp::now(), LEASE)
            .await
            .map_err(|error| error.to_string())?;
        let Some(job) = claimed else {
            break;
        };
        if handled == 0 {
            both_claimed.wait().await;
        }
        let lease = JobLease::of(&job, worker);
        let now = Timestamp::now();
        let index = job.payload.get("index").and_then(Value::as_u64);
        let retry = index.is_some_and(|index| index % 3 == 0) && job.attempts == 1;
        let defer = index.is_some_and(|index| index % 3 == 1) && job.deferrals == 0;
        if defer {
            store
                .release(&lease, now, ReleaseReason::Deferred, now)
                .await
                .map_err(|error| error.to_string())?;
        } else if retry {
            store
                .record_failure(&lease, true, now, "first attempt fails", now)
                .await
                .map_err(|error| error.to_string())?;
        } else {
            store
                .complete(&lease, now)
                .await
                .map_err(|error| error.to_string())?;
        }
        handled += 1;
        tokio::task::yield_now().await;
    }
    finish(&store).await?;
    Ok(handled)
}

async fn finish(store: &PostgresJobStore) -> Result<(), String> {
    match store.trace_sink() {
        Some(sink) => sink.finish().await.map_err(|error| error.to_string()),
        None => Err("store has no trace sink".to_owned()),
    }
}

async fn read_lines(pool: &PgPool, dir: &Path) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut lines = Vec::new();
    for line in database_trace_lines(pool).await? {
        lines.push(serde_json::from_str(&line)?);
    }
    let files = dir.join("JobLease");
    if !files.is_dir() {
        return Ok(lines);
    }
    for entry in std::fs::read_dir(files)? {
        for line in std::fs::read_to_string(entry?.path())?.lines() {
            lines.push(serde_json::from_str(line)?);
        }
    }
    Ok(lines)
}

fn sort_key(line: &Value) -> (u64, u64, String) {
    (
        line.get("seq").and_then(Value::as_u64).unwrap_or(0),
        line.get("clock").and_then(Value::as_u64).unwrap_or(0),
        line.get("node")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    )
}

fn render(lines: &[Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Moves the first claim after the next event of the same job. Returns the
/// 1-based line where the moved event now sits first, which TLC must reject.
fn reorder(lines: &mut [Value]) -> Option<usize> {
    let claim = lines
        .iter()
        .position(|line| line.get("event").and_then(Value::as_str) == Some("Claim"))?;
    let job = lines.get(claim)?.pointer("/args/job")?.clone();
    let next = claim
        + 1
        + lines
            .get(claim + 1..)?
            .iter()
            .position(|line| line.pointer("/args/job") == Some(&job))?;
    lines.swap(claim, next);
    Some(claim + 1)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_workers_produce_one_mergeable_trace() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let processes = tempfile::tempdir()?;

    let api = traced_store(&pool, processes.path(), "api")?;
    for index in 0..JOBS {
        let job = NewJob::new(KIND, json!({ "index": index }), MAX_ATTEMPTS);
        if index % 2 == 0 {
            api.enqueue(job).await?;
        } else {
            let mut transaction = pool.begin().await?;
            api.enqueue_in_transaction(&mut transaction, job).await?;
            transaction.commit().await?;
        }
    }
    finish(&api).await?;
    let both_claimed = Arc::new(Barrier::new(2));
    let first = tokio::spawn(work(
        traced_store(&pool, processes.path(), "w1")?,
        "w1",
        Arc::clone(&both_claimed),
    ));
    let second = tokio::spawn(work(
        traced_store(&pool, processes.path(), "w2")?,
        "w2",
        both_claimed,
    ));
    let handled = first.await?? + second.await??;
    assert!(handled > JOBS, "retries should add attempts");

    let mut lines = read_lines(&pool, processes.path()).await?;
    lines.sort_by_key(sort_key);
    let seqs: Vec<u64> = lines.iter().map(|line| sort_key(line).0).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[0] < pair[1]),
        "every event committed in PostgreSQL has its own seq"
    );
    assert_clock_follows_enqueue(&lines);
    assert!(
        lines
            .iter()
            .any(|line| line.get("node").and_then(Value::as_str) == Some("w1"))
            && lines
                .iter()
                .any(|line| line.get("node").and_then(Value::as_str) == Some("w2")),
        "both workers claimed jobs"
    );

    let mut reordered = lines.clone();
    let rejected_at = reorder(&mut reordered).ok_or("no claim to reorder")?;
    if let Some(dir) = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty()) {
        let out = PathBuf::from(dir).join("JobLease");
        std::fs::create_dir_all(&out)?;
        std::fs::write(out.join(format!("{TEST}-1.ndjson")), render(&lines))?;
        std::fs::write(
            out.join(format!("{TEST}_reordered_rejected_at_{rejected_at}.ndjson")),
            render(&reordered),
        )?;
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

/// Each claim's clock is above the clock the enqueue sent with the job. The
/// api here enqueues one job at a time, so it sent the clock it ticked right
/// before the `Enqueue` line, one below that line's clock.
fn assert_clock_follows_enqueue(lines: &[Value]) {
    let mut enqueued: BTreeMap<String, u64> = BTreeMap::new();
    for line in lines {
        let job = line
            .pointer("/args/job")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let clock = line.get("clock").and_then(Value::as_u64).unwrap_or(0);
        match line.get("event").and_then(Value::as_str) {
            Some("Enqueue") => {
                enqueued.insert(job, clock.saturating_sub(1));
            }
            Some("Claim") => {
                let sent = enqueued.get(&job).copied().unwrap_or(u64::MAX);
                assert!(
                    clock > sent,
                    "claim of {job} at clock {clock} before enqueue at {sent}"
                );
            }
            _ => {}
        }
    }
}
