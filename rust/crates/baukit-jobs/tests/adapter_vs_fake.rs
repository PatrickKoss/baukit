#![cfg(test)]
//! Holds `MemoryJobStore` equal to `PostgresJobStore`: generated command streams must give
//! the same results and leave the same rows after every step.

use std::{error::Error, num::NonZeroU32, path::PathBuf, time::Duration};

use baukit_jobs::{
    FailureDisposition, Job, JobLease, JobStore, MemoryJobStore, NewJob, PostgresJobStore,
    ReleaseReason, StoreError,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential,
    assert_job_store_conformance,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::Timestamp as SqlTimestamp;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const JOB_TYPES: [&str; 2] = ["df-a", "df-b"];
const WORKERS: [&str; 3] = ["worker-0", "worker-1", " "];
const KEYS: [&str; 2] = ["peer-0", "peer-1"];
const START_SECOND: i64 = 1_800_000_000;
const MAX_CLOCK_LAG_SECS: i64 = 5;

#[derive(Clone, Debug)]
enum Command {
    Advance(i64),
    Enqueue {
        job_type: usize,
        max_attempts: u32,
        delay: i64,
        idempotency_key: Option<u8>,
        concurrency_key: Option<usize>,
    },
    Claim {
        worker: usize,
        types: Types,
        lease_secs: u64,
        max_per_key: Option<u32>,
    },
    Complete(usize),
    Fail {
        lease: usize,
        retryable: bool,
        delay: i64,
    },
    Cancel(usize),
    Heartbeat {
        lease: usize,
        lease_secs: u64,
    },
    Release {
        lease: usize,
        reason: ReleaseReason,
        delay: i64,
    },
    Requeue {
        job_type: usize,
        jobs: [usize; 2],
    },
    RequestCancellation(usize),
    CancellationRequested(usize),
    OldestPendingAge(Types),
    QueueDepth(Types),
}

#[derive(Clone, Copy, Debug)]
enum Types {
    A,
    B,
    Both,
}

impl Types {
    const fn names(self) -> &'static [&'static str] {
        match self {
            Self::A => &[JOB_TYPES[0]],
            Self::B => &[JOB_TYPES[1]],
            Self::Both => &JOB_TYPES,
        }
    }
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let types = |rng: &mut DifferentialRng| [Types::A, Types::B, Types::Both][rng.index(3)];
    let small =
        |rng: &mut DifferentialRng, bound: u64| i64::try_from(rng.below(bound)).unwrap_or(0);
    match rng.below(15) {
        0 | 1 => Command::Advance(small(rng, 25) - MAX_CLOCK_LAG_SECS),
        2..=4 => Command::Enqueue {
            job_type: rng.index(JOB_TYPES.len()),
            max_attempts: u32::try_from(rng.below(3)).unwrap_or(0) + 1,
            delay: small(rng, 4) - 1,
            idempotency_key: rng
                .chance(1, 4)
                .then(|| u8::try_from(rng.below(2)).unwrap_or(0)),
            concurrency_key: rng.chance(1, 3).then(|| rng.index(KEYS.len())),
        },
        5..=7 => Command::Claim {
            worker: if rng.chance(1, 20) { 2 } else { rng.index(2) },
            types: types(rng),
            lease_secs: if rng.chance(1, 20) {
                0
            } else {
                5 + rng.below(20)
            },
            max_per_key: rng
                .chance(1, 3)
                .then(|| u32::try_from(rng.below(2)).unwrap_or(0) + 1),
        },
        8 => Command::Complete(rng.index(8)),
        9 => Command::Fail {
            lease: rng.index(8),
            retryable: rng.chance(2, 3),
            delay: small(rng, 10),
        },
        10 => Command::Cancel(rng.index(8)),
        11 => Command::Heartbeat {
            lease: rng.index(8),
            lease_secs: rng.below(20),
        },
        12 => Command::Release {
            lease: rng.index(8),
            reason: [
                ReleaseReason::Shutdown,
                ReleaseReason::Deferred,
                ReleaseReason::DeferredPastCap,
            ][rng.index(3)],
            delay: small(rng, 10),
        },
        13 => Command::Requeue {
            job_type: rng.index(JOB_TYPES.len()),
            jobs: [rng.index(8), rng.index(8)],
        },
        _ => match rng.below(4) {
            0 => Command::RequestCancellation(rng.index(8)),
            1 => Command::CancellationRequested(rng.index(8)),
            2 => Command::OldestPendingAge(types(rng)),
            _ => Command::QueueDepth(types(rng)),
        },
    }
}

/// The rows of one store, ordered by id, as the differential test compares them.
trait Rows {
    async fn rows(&self) -> Result<Vec<RowView>, String>;

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError>;
}

impl Rows for MemoryJobStore {
    async fn rows(&self) -> Result<Vec<RowView>, String> {
        let mut rows: Vec<RowView> = self.jobs().iter().map(RowView::of).collect();
        rows.sort_by_key(|row| row.id);
        Ok(rows)
    }

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(job_type, ids, now)
    }
}

impl Rows for PostgresJobStore {
    async fn rows(&self) -> Result<Vec<RowView>, String> {
        type Columns = (
            Uuid,
            String,
            i32,
            SqlTimestamp,
            Option<String>,
            Option<SqlTimestamp>,
            Option<String>,
            Option<String>,
            Option<SqlTimestamp>,
            i32,
            SqlTimestamp,
            i64,
        );
        let rows: Vec<Columns> = sqlx::query_as(
            "SELECT id, status, attempts, run_after, locked_by, locked_until, last_error, failure_reason, cancel_requested_at, deferrals, updated_at, claims FROM job_outbox ORDER BY id",
        )
        .fetch_all(self.pool())
        .await
        .map_err(|error| error.to_string())?;
        Ok(rows
            .into_iter()
            .map(|row| RowView {
                id: row.0,
                status: row.1,
                attempts: i64::from(row.2),
                claims: u64::try_from(row.11).unwrap_or(u64::MAX),
                run_after: row.3.to_jiff(),
                locked_by: row.4,
                locked_until: row.5.map(SqlTimestamp::to_jiff),
                last_error: row.6,
                failure_reason: row.7,
                cancel_requested_at: row.8.map(SqlTimestamp::to_jiff),
                deferrals: i64::from(row.9),
                updated_at: row.10.to_jiff(),
            })
            .collect())
    }

    async fn requeue(
        &self,
        job_type: &str,
        ids: &[Uuid],
        now: Timestamp,
    ) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(job_type, ids, now).await
    }
}

#[derive(Debug, PartialEq)]
struct RowView {
    id: Uuid,
    status: String,
    attempts: i64,
    claims: u64,
    run_after: Timestamp,
    locked_by: Option<String>,
    locked_until: Option<Timestamp>,
    last_error: Option<String>,
    failure_reason: Option<String>,
    cancel_requested_at: Option<Timestamp>,
    deferrals: i64,
    updated_at: Timestamp,
}

impl RowView {
    fn of(job: &Job) -> Self {
        Self {
            id: job.id,
            status: serde_json::to_value(job.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default(),
            attempts: i64::from(job.attempts),
            claims: job.claims,
            run_after: job.run_after,
            locked_by: job.locked_by.clone(),
            locked_until: job.locked_until,
            last_error: job.last_error.clone(),
            failure_reason: job
                .failure_reason
                .and_then(|reason| serde_json::to_value(reason).ok())
                .and_then(|value| value.as_str().map(str::to_owned)),
            cancel_requested_at: job.cancel_requested_at,
            deferrals: i64::from(job.deferrals),
            updated_at: job.updated_at,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Observed {
    result: String,
    rows: Result<Vec<RowView>, String>,
}

/// Applies commands to one store. Both drivers allocate the same ids and leases.
struct Driver<S> {
    store: S,
    now: Timestamp,
    next_id: u128,
    jobs: Vec<Uuid>,
    leases: Vec<JobLease>,
}

impl<S> Driver<S> {
    fn new(store: S) -> Self {
        Self {
            store,
            now: Timestamp::from_second(START_SECOND).unwrap_or(Timestamp::UNIX_EPOCH),
            next_id: 1,
            jobs: Vec::new(),
            leases: Vec::new(),
        }
    }

    fn at(&self, seconds: i64) -> Timestamp {
        self.now
            .saturating_add(SignedDuration::from_secs(seconds))
            .unwrap_or(self.now)
    }

    fn job(&self, index: usize) -> Uuid {
        pick(&self.jobs, index).copied().unwrap_or(Uuid::nil())
    }

    fn lease(&self, index: usize) -> JobLease {
        pick(&self.leases, index)
            .cloned()
            .unwrap_or_else(|| JobLease::new(Uuid::nil(), WORKERS[0], 1))
    }
}

fn pick<T>(items: &[T], index: usize) -> Option<&T> {
    items.get(index.checked_rem(items.len())?)
}

fn shown<T: std::fmt::Debug>(result: Result<T, StoreError>) -> String {
    match result {
        Ok(value) => format!("{value:?}"),
        Err(StoreError::InvalidInput(message)) => format!("invalid input: {message}"),
        Err(error) => format!("error: {error}"),
    }
}

impl<S: JobStore + Rows> Driver<S> {
    async fn enqueue(&mut self, command: &Command) -> String {
        let Command::Enqueue {
            job_type,
            max_attempts,
            delay,
            idempotency_key,
            concurrency_key,
        } = command
        else {
            return String::new();
        };
        let id = Uuid::from_u128(self.next_id);
        self.next_id += 1;
        let mut job = NewJob::new(
            JOB_TYPES[*job_type],
            json!({ "n": self.next_id }),
            *max_attempts,
        )
        .run_after(self.at(*delay));
        job.id = id;
        job.created_at = self.now;
        if let Some(key) = idempotency_key {
            job = job.idempotency_key(format!("key-{key}"));
        }
        if let Some(key) = concurrency_key {
            job = job.concurrency_key(KEYS[*key]);
        }
        let outcome = self.store.enqueue(job).await;
        if let Ok(outcome) = &outcome
            && outcome.created
        {
            self.jobs.push(outcome.job.id);
        }
        shown(outcome.map(|outcome| (outcome.job.id, outcome.created)))
    }

    async fn claim(&mut self, command: &Command) -> String {
        let Command::Claim {
            worker,
            types,
            lease_secs,
            max_per_key,
        } = command
        else {
            return String::new();
        };
        let claimed = self
            .store
            .claim_with_key_limit(
                WORKERS[*worker],
                types.names(),
                self.now,
                Duration::from_secs(*lease_secs),
                max_per_key.and_then(NonZeroU32::new),
            )
            .await;
        if let Ok(Some(job)) = &claimed {
            self.leases.push(JobLease::of(job, WORKERS[*worker]));
        }
        shown(claimed.map(|job| job.map(|job| RowView::of(&job))))
    }

    async fn run(&mut self, command: &Command) -> String {
        let now = self.now;
        match command {
            Command::Advance(seconds) => {
                self.now = self.at(*seconds);
                String::new()
            }
            Command::Enqueue { .. } => self.enqueue(command).await,
            Command::Claim { .. } => self.claim(command).await,
            Command::Complete(lease) => shown(self.store.complete(&self.lease(*lease), now).await),
            Command::Fail {
                lease,
                retryable,
                delay,
            } => {
                let lease = self.lease(*lease);
                let retry_at = self.at(*delay);
                shown(
                    self.store
                        .record_failure(&lease, *retryable, retry_at, " handler\0 failed ", now)
                        .await,
                )
            }
            Command::Cancel(lease) => shown(self.store.cancel(&self.lease(*lease), now).await),
            Command::Heartbeat { lease, lease_secs } => shown(
                self.store
                    .heartbeat(&self.lease(*lease), Duration::from_secs(*lease_secs), now)
                    .await,
            ),
            Command::Release {
                lease,
                reason,
                delay,
            } => {
                let lease = self.lease(*lease);
                let run_after = self.at(*delay);
                let released: Result<Option<FailureDisposition>, _> =
                    self.store.release(&lease, run_after, *reason, now).await;
                shown(released)
            }
            Command::Requeue { job_type, jobs } => {
                let ids = jobs.map(|job| self.job(job));
                let requeued = self.store.requeue(JOB_TYPES[*job_type], &ids, now).await;
                shown(requeued.map(|mut ids| {
                    ids.sort_unstable();
                    ids
                }))
            }
            Command::RequestCancellation(job) => {
                shown(self.store.request_cancellation(self.job(*job), now).await)
            }
            Command::CancellationRequested(job) => {
                shown(self.store.cancellation_requested(self.job(*job)).await)
            }
            Command::OldestPendingAge(types) => {
                shown(self.store.oldest_pending_age(types.names(), now).await)
            }
            Command::QueueDepth(types) => shown(self.store.queue_depth(types.names()).await),
        }
    }
}

impl<S: JobStore + Rows> DifferentialSubject<Command> for Driver<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let result = self.run(command).await;
        Observed {
            result,
            rows: self.store.rows().await,
        }
    }
}

async fn postgres() -> Result<(baukit_test::PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, pool))
}

#[tokio::test]
async fn memory_store_passes_the_job_store_conformance_suite() {
    assert_job_store_conformance(&MemoryJobStore::new()).await;
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_store_passes_the_job_store_conformance_suite() -> Result<(), TestError> {
    let (_fixture, pool) = postgres().await?;
    assert_job_store_conformance(&PostgresJobStore::new(pool)).await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_fixture, pool) = postgres().await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            sqlx::query("TRUNCATE job_outbox")
                .execute(&pool)
                .await
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(Driver::new(PostgresJobStore::new(pool.clone())))
        },
        async || Ok::<_, String>(Driver::new(MemoryJobStore::new())),
    )
    .await;
    Ok(())
}

#[test]
fn generated_streams_reach_every_command() {
    let mut rng = DifferentialRng::new(1);
    let mut seen = [false; 13];
    for _ in 0..2_000 {
        let index = match generate(&mut rng) {
            Command::Advance(_) => 0,
            Command::Enqueue { .. } => 1,
            Command::Claim { .. } => 2,
            Command::Complete(_) => 3,
            Command::Fail { .. } => 4,
            Command::Cancel(_) => 5,
            Command::Heartbeat { .. } => 6,
            Command::Release { .. } => 7,
            Command::RequestCancellation(_) => 8,
            Command::CancellationRequested(_) => 9,
            Command::OldestPendingAge(_) => 10,
            Command::QueueDepth(_) => 11,
            Command::Requeue { .. } => 12,
        };
        seen[index] = true;
    }
    assert!(seen.iter().all(|seen| *seen), "{seen:?}");
}
