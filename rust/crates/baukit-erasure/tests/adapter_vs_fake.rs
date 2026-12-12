#![cfg(test)]

use baukit_config::Secret;
use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureService, ErasureSnapshot, ErasureState, ErasureStore,
    IDENTITY_DELETE_JOB_TYPE, IdentityDeletionError, IdentityDeletionHandler, IdentityRetention,
    MemoryErasureService, MemoryErasureStore, MemoryUnitOfWork, PgUnitOfWork,
    PostgresErasureService, PostgresErasureStore, ProductErasure,
};
use baukit_jobs::{
    JobCancellation, JobHandler, JobLease, JobStatus, JobStore, MemoryJobStore, PostgresJobStore,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, FakeIdentityAccountDeleter,
    PostgresTestContainer, PostgresTestDatabase, check_differential,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{
    collections::BTreeSet,
    error::Error,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

const SUBJECTS: [&str; 2] = ["alice", "bob"];
const KEYS: u64 = 4;
const HASH_KEY: &str = "differential-key-with-at-least-32-bytes";
const PROVIDER: &str = "test";
const MAX_ATTEMPTS: u32 = 2;
const WORKER: &str = "differential-worker";
const LEASE: Duration = Duration::from_secs(60);
const PG_CONNECTIONS: u32 = 4;

#[derive(Clone, Debug)]
enum Command {
    Erase {
        subject: usize,
        key: u64,
        inline_fails: bool,
    },
    Concurrent {
        subject: usize,
        keys: (u64, u64),
    },
    RunJob {
        fails: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    results: Vec<String>,
    stored: Stored,
}

#[derive(Debug, PartialEq, Eq)]
struct Stored {
    erasure: ErasureSnapshot,
    jobs: Vec<String>,
    profiles: Vec<String>,
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let subject = rng.index(SUBJECTS.len());
    match rng.below(4) {
        0 => Command::Concurrent {
            subject,
            keys: (rng.below(KEYS), rng.below(KEYS)),
        },
        1 => Command::RunJob {
            fails: rng.chance(1, 2),
        },
        _ => Command::Erase {
            subject,
            key: rng.below(KEYS),
            inline_fails: rng.chance(1, 2),
        },
    }
}

fn key(index: u64) -> String {
    format!("differential-key-{index:04}")
}

fn shown<T: std::fmt::Debug, E: std::fmt::Display>(result: Result<T, E>) -> String {
    match result {
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("error: {error}"),
    }
}

fn retention(
    fake: &Arc<FakeIdentityAccountDeleter>,
) -> IdentityRetention<Arc<FakeIdentityAccountDeleter>> {
    IdentityRetention::Delete {
        deleter: Arc::clone(fake),
        provider_id: PROVIDER.into(),
        inline_timeout: Duration::from_secs(5),
        max_attempts: MAX_ATTEMPTS,
    }
}

fn deletion(fails: bool) -> Result<(), IdentityDeletionError> {
    if fails {
        Err(IdentityDeletionError::Retryable)
    } else {
        Ok(())
    }
}

/// Claims the next identity job at a time past every retry delay and runs the handler on it
/// the way the job runner does.
async fn run_job<S: ErasureStore, J: JobStore>(
    jobs: &J,
    handler: &IdentityDeletionHandler<Arc<FakeIdentityAccountDeleter>, S>,
) -> String {
    let now = Timestamp::now() + SignedDuration::from_hours(1);
    let claimed = jobs
        .claim(WORKER, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
        .await;
    let job = match claimed {
        Ok(Some(job)) => job,
        other => return format!("claim: {}", shown(other.map(|job| job.is_some()))),
    };
    let lease = JobLease::new(job.id, WORKER, job.attempts);
    let handled = handler
        .handle(&job, JobCancellation::detached(lease.clone()))
        .await;
    let Err(error) = handled else {
        return "handled".into();
    };
    let disposition = jobs
        .record_failure(&lease, error.is_retryable(), now, "differential", now)
        .await;
    format!("failed: {}", shown(disposition))
}

fn status_name(status: JobStatus) -> String {
    format!("{status:?}")
}

struct Memory {
    service: MemoryErasureService<Arc<FakeIdentityAccountDeleter>>,
    handler: IdentityDeletionHandler<Arc<FakeIdentityAccountDeleter>, MemoryErasureStore>,
    store: MemoryErasureStore,
    fake: Arc<FakeIdentityAccountDeleter>,
    product: MemoryProfiles,
}

#[derive(Clone)]
struct MemoryProfiles(Arc<Mutex<BTreeSet<String>>>);

impl ProductErasure<MemoryUnitOfWork> for MemoryProfiles {
    async fn erase(&self, work: &mut MemoryUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        tokio::task::yield_now().await;
        let profiles = Arc::clone(&self.0);
        let subject = subject.to_owned();
        work.on_commit(move || {
            profiles
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&subject);
        });
        Ok(())
    }
}

impl Memory {
    fn new() -> Result<Self, Box<dyn Error>> {
        let store = MemoryErasureStore::new(MemoryJobStore::new(), Secret::new(HASH_KEY.into()))?;
        let fake = Arc::new(FakeIdentityAccountDeleter::default());
        Ok(Self {
            service: ErasureService::new(store.clone(), retention(&fake))?,
            handler: IdentityDeletionHandler::new(
                store.clone(),
                PROVIDER.into(),
                Arc::clone(&fake),
            ),
            store,
            fake,
            product: MemoryProfiles(Arc::new(Mutex::new(
                SUBJECTS
                    .iter()
                    .map(|subject| (*subject).to_owned())
                    .collect(),
            ))),
        })
    }

    fn stored(&self) -> Stored {
        Stored {
            erasure: self.store.snapshot(),
            jobs: self
                .store
                .jobs()
                .jobs()
                .into_iter()
                .map(|job| status_name(job.status))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            profiles: self
                .product
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned()
                .collect(),
        }
    }
}

impl DifferentialSubject<Command> for Memory {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let results = match command {
            Command::Erase {
                subject,
                key: index,
                inline_fails,
            } => {
                self.fake.push_outcome(deletion(*inline_fails));
                let outcome = self
                    .service
                    .erase(SUBJECTS[*subject], None, &key(*index), &self.product)
                    .await;
                vec![shown(outcome.map(|outcome| outcome.status))]
            }
            Command::Concurrent { subject, keys } => {
                let (first_key, second_key) = (key(keys.0), key(keys.1));
                let (first, second) = tokio::join!(
                    self.service
                        .erase(SUBJECTS[*subject], None, &first_key, &self.product),
                    self.service
                        .erase(SUBJECTS[*subject], None, &second_key, &self.product),
                );
                sorted(Vec::from(
                    [first, second].map(|outcome| shown(outcome.map(|o| o.status))),
                ))
            }
            Command::RunJob { fails } => {
                self.fake.push_outcome(deletion(*fails));
                vec![run_job(self.store.jobs(), &self.handler).await]
            }
        };
        Observed {
            results,
            stored: self.stored(),
        }
    }
}

fn sorted(mut results: Vec<String>) -> Vec<String> {
    results.sort();
    results
}

struct Postgres {
    _database: PostgresTestDatabase,
    pool: PgPool,
    service: PostgresErasureService<Arc<FakeIdentityAccountDeleter>>,
    handler: IdentityDeletionHandler<Arc<FakeIdentityAccountDeleter>, PostgresErasureStore>,
    jobs: PostgresJobStore,
    fake: Arc<FakeIdentityAccountDeleter>,
}

struct PostgresProfiles;

impl ProductErasure for PostgresProfiles {
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        tokio::task::yield_now().await;
        sqlx::query("DELETE FROM profiles WHERE subject = $1")
            .bind(subject)
            .execute(work.connection())
            .await?;
        Ok(())
    }
}

const MIGRATIONS: [&str; 13] = [
    baukit_jobs::POSTGRES_MIGRATION_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
    baukit_erasure::POSTGRES_MIGRATION_SQL,
    baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
    baukit_erasure::POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL,
];

impl Postgres {
    async fn new(container: &PostgresTestContainer) -> Result<Self, Box<dyn Error>> {
        let database = container.create_database().await?;
        let pool = PgPoolOptions::new()
            .max_connections(PG_CONNECTIONS)
            .connect(database.connection_url())
            .await?;
        for migration in MIGRATIONS {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        sqlx::raw_sql(
            "CREATE TABLE profiles (subject TEXT PRIMARY KEY); \
             INSERT INTO profiles VALUES ('alice'), ('bob');",
        )
        .execute(&pool)
        .await?;
        let store = PostgresErasureStore::new(pool.clone(), Secret::new(HASH_KEY.into()))?;
        let fake = Arc::new(FakeIdentityAccountDeleter::default());
        Ok(Self {
            _database: database,
            service: ErasureService::new(store.clone(), retention(&fake))?,
            handler: IdentityDeletionHandler::new(store, PROVIDER.into(), Arc::clone(&fake)),
            jobs: PostgresJobStore::new(pool.clone()),
            pool,
            fake,
        })
    }

    async fn stored(&self) -> Result<Stored, sqlx::Error> {
        let operations: Vec<(Vec<u8>, String)> = sqlx::query_as(
            "SELECT subject_hash, state FROM erasure_operations ORDER BY subject_hash, state",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut operations: Vec<(Vec<u8>, ErasureState)> = operations
            .into_iter()
            .map(|(hash, state)| {
                serde_json::from_value(serde_json::Value::String(state))
                    .map(|state| (hash, state))
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))
            })
            .collect::<Result<_, _>>()?;
        operations.sort();
        let fences =
            sqlx::query_scalar("SELECT subject_hash FROM erasure_fences ORDER BY subject_hash")
                .fetch_all(&self.pool)
                .await?;
        let statuses: Vec<String> =
            sqlx::query_scalar("SELECT DISTINCT status FROM job_outbox ORDER BY status")
                .fetch_all(&self.pool)
                .await?;
        let jobs = statuses
            .into_iter()
            .map(|status| {
                serde_json::from_value::<JobStatus>(serde_json::Value::String(status))
                    .map(status_name)
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))
            })
            .collect::<Result<BTreeSet<_>, _>>()?
            .into_iter()
            .collect();
        let profiles = sqlx::query_scalar("SELECT subject FROM profiles ORDER BY subject")
            .fetch_all(&self.pool)
            .await?;
        Ok(Stored {
            erasure: ErasureSnapshot { operations, fences },
            jobs,
            profiles,
        })
    }
}

impl DifferentialSubject<Command> for Postgres {
    type Output = Result<Observed, String>;

    async fn apply(&mut self, command: &Command) -> Result<Observed, String> {
        let results = match command {
            Command::Erase {
                subject,
                key: index,
                inline_fails,
            } => {
                self.fake.push_outcome(deletion(*inline_fails));
                let outcome = self
                    .service
                    .erase(SUBJECTS[*subject], None, &key(*index), &PostgresProfiles)
                    .await;
                vec![shown(outcome.map(|outcome| outcome.status))]
            }
            Command::Concurrent { subject, keys } => {
                let (first_key, second_key) = (key(keys.0), key(keys.1));
                let (first, second) = tokio::join!(
                    self.service
                        .erase(SUBJECTS[*subject], None, &first_key, &PostgresProfiles),
                    self.service
                        .erase(SUBJECTS[*subject], None, &second_key, &PostgresProfiles),
                );
                sorted(Vec::from(
                    [first, second].map(|outcome| shown(outcome.map(|o| o.status))),
                ))
            }
            Command::RunJob { fails } => {
                self.fake.push_outcome(deletion(*fails));
                vec![run_job(&self.jobs, &self.handler).await]
            }
        };
        let stored = self.stored().await.map_err(|error| error.to_string())?;
        Ok(Observed { results, stored })
    }
}

/// Lifts the memory output into the PostgreSQL output type, which also carries a failure to
/// read the stored rows.
struct Lifted(Memory);

impl DifferentialSubject<Command> for Lifted {
    type Output = Result<Observed, String>;

    async fn apply(&mut self, command: &Command) -> Result<Observed, String> {
        Ok(self.0.apply(command).await)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker PostgreSQL"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let config = DifferentialConfig {
        first_seed: 1,
        seeds: 8,
        steps: 12,
    };
    check_differential(
        config,
        generate,
        async || {
            Postgres::new(&container)
                .await
                .map_err(|error| error.to_string())
        },
        async || Memory::new().map(Lifted).map_err(|error| error.to_string()),
    )
    .await?;
    Ok(())
}

async fn assert_failed_operation_never_completes(
    store: &impl ErasureStore,
) -> Result<(), Box<dyn Error>> {
    let operation_id = uuid::Uuid::new_v4();
    let mut work = store.begin().await?;
    let pending = ErasureOutcome {
        status: ErasureState::Pending,
        operation_id,
        completed_at: None,
    };
    store
        .record_operation(&mut work, SUBJECTS[0], &key(0), &pending)
        .await?;
    store.commit(work).await?;
    assert!(store.fail(operation_id).await?);

    let mut work = store.begin().await?;
    let completed = store.complete(&mut work, operation_id).await;
    assert!(
        matches!(completed, Err(ErasureError::OperationFailed)),
        "{completed:?}"
    );
    store.commit(work).await?;
    let status = store.status(SUBJECTS[0], operation_id).await?;
    assert_eq!(
        status.map(|outcome| outcome.status),
        Some(ErasureState::Failed)
    );
    Ok(())
}

#[tokio::test]
async fn memory_store_never_completes_a_failed_operation() -> Result<(), Box<dyn Error>> {
    assert_failed_operation_never_completes(&Memory::new()?.store).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_store_never_completes_a_failed_operation() -> Result<(), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let postgres = Postgres::new(&container).await?;
    let store = PostgresErasureStore::new(postgres.pool.clone(), Secret::new(HASH_KEY.into()))?;
    assert_failed_operation_never_completes(&store).await
}
