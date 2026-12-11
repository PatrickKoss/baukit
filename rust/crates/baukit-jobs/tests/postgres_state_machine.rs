#![cfg(test)]
//! The jobs lifecycle as a random state machine on PostgreSQL.
//!
//! `LIVE` jobs in the queue at once and three runner slots: two share worker id
//! `w1`, one is `w2`, the slots of `models/JobLease`. Actions are claim,
//! complete, fail, expire (the clock passes every lease), cancel of a random
//! job, and stall (a slot keeps a lease it never acts on). A terminal job is
//! replaced by a new one, up to `JOBS` per seed; slots keep their leases.
//! Invariant: a job only reaches `succeeded` through a completion by its latest
//! attempt.
//!
//! With `--features trace-validation` and `BAUKIT_TRACE_DIR` set, each seed
//! writes `JobLease/postgres_state_machine-<seed>.ndjson`: its trace file
//! merged with its rows of `baukit_trace_events`. `models/trace-check.sh`
//! checks each job's events in it against the model.
use std::{collections::BTreeMap, error::Error, path::PathBuf, time::Duration};

use baukit_jobs::{JobLease, JobStore as _, NewJob, PostgresJobStore};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const WORKERS: [&str; 3] = ["w1", "w1", "w2"];
const KIND: &str = "machine.job";
const SLOTS: usize = WORKERS.len();
const MAX_ATTEMPTS: u32 = 3;
const LIVE: usize = 4;
const JOBS: usize = 16;
const STEPS: usize = 120;
const SEEDS: u64 = 8;
const LEASE: Duration = Duration::from_secs(30);

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

/// P-10: a job only reaches `succeeded` through a completion by its latest attempt.
/// Guards: baukit_jobs::store::lease::finish_on
/// Mutant: crates/baukit-jobs/src/store/lease.rs: `owned_lease_predicate!("$5")` -> `owned_lease_predicate!("GREATEST($5, attempts)")`
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn succeeded_jobs_were_completed_by_their_latest_attempt() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    for seed in 1..=SEEDS {
        let store = traced_store(&pool, seed)?;
        run(&pool, &store, seed).await?;
        finish_trace(&pool, &store).await?;
    }
    pool.close().await;
    drop(fixture);
    baukit_test::assertions::check();
    Ok(())
}

async fn run(pool: &PgPool, store: &PostgresJobStore, seed: u64) -> Result<(), Box<dyn Error>> {
    sqlx::query("DELETE FROM job_outbox").execute(pool).await?;
    let mut enqueued = 0;
    while enqueued < LIVE {
        enqueue(store).await?;
        enqueued += 1;
    }
    let mut random = Random(seed);
    let mut now = Timestamp::now();
    let mut slots: Vec<Option<JobLease>> = vec![None; SLOTS];
    let mut completed_by: BTreeMap<Uuid, u32> = BTreeMap::new();
    for _ in 0..STEPS {
        while enqueued < JOBS && live_jobs(pool).await? < LIVE {
            enqueue(store).await?;
            enqueued += 1;
        }
        let slot = random.below(SLOTS);
        let worker = WORKERS.get(slot).copied().ok_or("slot out of range")?;
        let held = slots.get_mut(slot).ok_or("slot out of range")?;
        match random.below(8) {
            0 | 1 => {
                if held.is_none()
                    && let Some(claimed) = store.claim(worker, &[KIND], now, LEASE).await?
                {
                    *held = Some(JobLease::of(&claimed, worker));
                }
            }
            2 | 3 => {
                if let Some(lease) = held.take() {
                    let latest = attempts(pool, lease.job_id).await?;
                    if store.complete(&lease, now).await? {
                        assert_eq!(lease.attempt, latest, "seed {seed}: stale completion");
                        completed_by.insert(lease.job_id, lease.attempt);
                    }
                }
            }
            4 => {
                if let Some(lease) = held.take() {
                    store
                        .record_failure(&lease, random.below(2) == 0, now, "failed", now)
                        .await?;
                }
            }
            5 => now += SignedDuration::from_mins(1),
            6 => {
                let jobs = job_ids(pool).await?;
                let job = *jobs.get(random.below(jobs.len())).ok_or("no jobs")?;
                store.request_cancellation(job, now).await?;
                if store.cancellation_requested(job).await?
                    && let Some(lease) = slots
                        .iter_mut()
                        .find(|held| held.as_ref().is_some_and(|lease| lease.job_id == job))
                        .and_then(Option::take)
                {
                    store.cancel(&lease, now).await?;
                }
            }
            _ => now += SignedDuration::from_secs(1),
        }
    }
    assert_succeeded_by_latest(pool, &completed_by, seed).await
}

#[cfg(feature = "trace-validation")]
fn traced_store(pool: &PgPool, seed: u64) -> Result<PostgresJobStore, Box<dyn Error>> {
    use baukit_trace::{SelectedTraceSink, TraceRun};
    let run = TraceRun::new("postgres_state_machine", seed)?;
    Ok(PostgresJobStore::new(pool.clone()).with_trace_sink(SelectedTraceSink::from_env(run)))
}

#[cfg(not(feature = "trace-validation"))]
fn traced_store(pool: &PgPool, _seed: u64) -> Result<PostgresJobStore, Box<dyn Error>> {
    Ok(PostgresJobStore::new(pool.clone()))
}

/// Merges the seed's rows of `baukit_trace_events` into its trace file by `seq`.
#[cfg(feature = "trace-validation")]
async fn finish_trace(pool: &PgPool, store: &PostgresJobStore) -> Result<(), Box<dyn Error>> {
    use baukit_trace::{TRACE_DIR_ENV, TraceSink as _};
    let Some(sink) = store.trace_sink() else {
        return Ok(());
    };
    sink.finish().await?;
    let Some(process) = sink.process() else {
        return Ok(());
    };
    let Some(dir) = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty()) else {
        return Ok(());
    };
    let path = PathBuf::from(dir)
        .join("JobLease")
        .join(format!("{process}.ndjson"));
    let mut lines: Vec<(u64, String)> = sqlx::query_as::<_, (i64, String)>(
        "SELECT seq, line FROM baukit_trace_events WHERE process = $1",
    )
    .bind(&process)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(seq, line)| Ok::<_, std::num::TryFromIntError>((u64::try_from(seq)?, line)))
    .collect::<Result<_, _>>()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            for line in text.lines() {
                let value: serde_json::Value = serde_json::from_str(line)?;
                let seq = value
                    .get("seq")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or("line without seq")?;
                lines.push((seq, line.to_owned()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Err(error) => return Err(error.into()),
    }
    lines.sort_by_key(|(seq, _)| *seq);
    let merged: String = lines.into_iter().map(|(_, line)| line + "\n").collect();
    std::fs::write(&path, merged)?;
    Ok(())
}

#[cfg(not(feature = "trace-validation"))]
fn finish_trace(
    _pool: &PgPool,
    _store: &PostgresJobStore,
) -> std::future::Ready<Result<(), Box<dyn Error>>> {
    std::future::ready(Ok(()))
}

async fn assert_succeeded_by_latest(
    pool: &PgPool,
    completed_by: &BTreeMap<Uuid, u32>,
    seed: u64,
) -> Result<(), Box<dyn Error>> {
    let succeeded: Vec<(Uuid, i32)> =
        sqlx::query_as("SELECT id, attempts FROM job_outbox WHERE status = 'succeeded'")
            .fetch_all(pool)
            .await?;
    for (id, attempts) in succeeded {
        assert_eq!(
            completed_by.get(&id).copied(),
            Some(u32::try_from(attempts)?),
            "seed {seed}: job {id} succeeded without its latest attempt completing it"
        );
    }
    Ok(())
}

async fn attempts(pool: &PgPool, id: Uuid) -> Result<u32, Box<dyn Error>> {
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM job_outbox WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(u32::try_from(attempts)?)
}

async fn enqueue(store: &PostgresJobStore) -> Result<Uuid, Box<dyn Error>> {
    Ok(store
        .enqueue(NewJob::new(KIND, json!({}), MAX_ATTEMPTS))
        .await?
        .job
        .id)
}

async fn live_jobs(pool: &PgPool) -> Result<usize, Box<dyn Error>> {
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_outbox WHERE status NOT IN ('succeeded', 'failed', 'cancelled')",
    )
    .fetch_one(pool)
    .await?;
    Ok(usize::try_from(live)?)
}

async fn job_ids(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM job_outbox ORDER BY created_at, id")
        .fetch_all(pool)
        .await
}
