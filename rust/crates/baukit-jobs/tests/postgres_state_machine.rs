#![cfg(test)]
//! P-10: jobs lifecycle as a random state machine on PostgreSQL.
//!
//! Jobs one after another, three runner slots: two share worker id `w1`, one is `w2`, the
//! slots of `models/JobLease`. Actions are claim, complete, fail, expire (the
//! clock passes every lease), cancel, and stall (a slot keeps a lease it never
//! acts on). Invariant: a job only reaches `succeeded` through a completion by
//! its latest attempt. A new job is enqueued once the current one is terminal,
//! up to `JOBS` per seed; the slots drop their leases at that point.
//!
//! With `--features trace-validation` and `BAUKIT_TRACE_DIR` set, each seed
//! writes `JobLease/postgres_state_machine-<seed>.ndjson` for
//! `models/trace-check.sh`.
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

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn succeeded_jobs_were_completed_by_their_latest_attempt() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    for seed in 1..=SEEDS {
        let store = traced_store(&pool, seed)?;
        run(&pool, &store, seed).await?;
        finish_trace(&store).await?;
    }
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn run(pool: &PgPool, store: &PostgresJobStore, seed: u64) -> Result<(), Box<dyn Error>> {
    sqlx::query("DELETE FROM job_outbox").execute(pool).await?;
    let mut job = enqueue(store).await?;
    let mut enqueued = 1;
    let mut random = Random(seed);
    let mut now = Timestamp::now();
    let mut slots: Vec<Option<JobLease>> = vec![None; SLOTS];
    let mut completed_by: BTreeMap<Uuid, u32> = BTreeMap::new();
    for _ in 0..STEPS {
        if enqueued < JOBS && is_terminal(pool, job).await? {
            slots.fill(None);
            job = enqueue(store).await?;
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
                store.request_cancellation(job, now).await?;
                if store.cancellation_requested(job).await?
                    && let Some(lease) = slots.iter_mut().find_map(Option::take)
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

#[cfg(feature = "trace-validation")]
async fn finish_trace(store: &PostgresJobStore) -> Result<(), Box<dyn Error>> {
    use baukit_trace::TraceSink as _;
    if let Some(sink) = store.trace_sink() {
        sink.finish().await?;
    }
    Ok(())
}

#[cfg(not(feature = "trace-validation"))]
fn finish_trace(_store: &PostgresJobStore) -> std::future::Ready<Result<(), Box<dyn Error>>> {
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

async fn is_terminal(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT status IN ('succeeded', 'failed', 'cancelled') FROM job_outbox WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}
