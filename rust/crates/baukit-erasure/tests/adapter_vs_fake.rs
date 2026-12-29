#![cfg(test)]

use crate::postgres_database::{self, TestDatabase};
use baukit_audit::NoAuditEvents;
use baukit_credential_vault::managed::{
    KeyChangeLog, KeyRingStore, KeyRotation, ManagedKeyError, ManagedKeys, PassTime, SealedRows,
};
use baukit_erasure::{
    ErasureAudit, ErasureError, ErasureOutcome, ErasureService, ErasureState, ErasureStore,
    IDENTITY_DELETE_JOB_TYPE, IdentityAccountDeleter, IdentityDeletionError,
    IdentityDeletionHandler, IdentityRetention, MemoryErasureStore, MemoryUnitOfWork, PgUnitOfWork,
    PostgresErasureStore, ProductErasure,
    test_support::{IgnoredKeyChanges, started_hash_keys, started_memory_store},
};
use baukit_jobs::{
    JobCancellation, JobHandler, JobLease, JobStatus, JobStore, MemoryJobStore, NewJob,
    PostgresJobStore,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, PostgresTestDatabase,
    PostgresTestDatabases, SHARED_SERVER_URL_VAR, check_differential,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::{Connection as _, PgConnection, PgPool, postgres::PgPoolOptions};
use std::{
    collections::BTreeSet,
    error::Error,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

const SUBJECTS: [&str; 2] = ["alice", "bob"];
const KEYS: usize = 4;
const RACERS: usize = 2;
const PROVIDER: &str = "test";
const MAX_ATTEMPTS: u32 = 2;
const WORKER: &str = "differential-worker";
const LEASE: Duration = Duration::from_secs(60);
const PG_CONNECTIONS: u32 = 4;
const STEPS: usize = 12;
const ZERO_WAIT: SignedDuration = SignedDuration::ZERO;
const ACTIVATION: SignedDuration = SignedDuration::from_mins(10);
const RETIRED: SignedDuration = SignedDuration::from_hours(48);
const BETWEEN_ROTATIONS: SignedDuration = SignedDuration::from_hours(72);

#[derive(Clone, Debug)]
enum Command {
    Erase {
        subject: usize,
        key: usize,
        signed_in_again: bool,
        inline_fails: bool,
    },
    Concurrent {
        subject: usize,
        keys: (usize, usize),
        inline_fails: bool,
    },
    RunJob {
        fails: bool,
    },
    Requeue,
    RotateHashKey,
}

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    results: Vec<String>,
    stored: Stored,
}

#[derive(Debug, PartialEq, Eq)]
struct Stored {
    /// `(subject, key version, state)` per operation, sorted.
    operations: Vec<(&'static str, i32, ErasureState)>,
    /// `(subject, key version)` per fence, sorted.
    fences: Vec<(&'static str, i32)>,
    jobs: Vec<String>,
    profiles: Vec<String>,
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let subject = rng.index(SUBJECTS.len());
    match rng.below(8) {
        0 => Command::Concurrent {
            subject,
            keys: (rng.index(KEYS), rng.index(KEYS)),
            inline_fails: rng.chance(1, 2),
        },
        1 | 2 => Command::RunJob {
            fails: rng.chance(1, 2),
        },
        3 => Command::Requeue,
        4 => Command::RotateHashKey,
        _ => Command::Erase {
            subject,
            key: rng.index(KEYS),
            signed_in_again: rng.chance(1, 2),
            inline_fails: rng.chance(1, 2),
        },
    }
}

fn key(index: usize) -> String {
    format!("differential-key-{index:04}")
}

fn shown<T: std::fmt::Debug, E: std::fmt::Display>(result: Result<T, E>) -> String {
    match result {
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("error: {error}"),
    }
}

fn retention(fake: &Arc<RacingDeleter>) -> IdentityRetention<Arc<RacingDeleter>> {
    IdentityRetention::Delete {
        deleter: Arc::clone(fake),
        provider_id: PROVIDER.into(),
        inline_timeout: Duration::from_secs(5),
        max_attempts: MAX_ATTEMPTS,
    }
}

/// A provider that answers no deletion of a race before both racers deleted or returned.
/// Otherwise the loser on an equal key replays the receipt while the winner completes it, and
/// reads either state.
struct RacingDeleter {
    fails: AtomicBool,
    arrived: watch::Sender<usize>,
}

impl RacingDeleter {
    fn new() -> Self {
        Self {
            fails: AtomicBool::new(false),
            arrived: watch::Sender::new(RACERS),
        }
    }

    fn alone(&self, fails: bool) {
        self.fails.store(fails, Ordering::SeqCst);
        self.arrived.send_replace(RACERS);
    }

    fn race(&self, fails: bool) {
        self.fails.store(fails, Ordering::SeqCst);
        self.arrived.send_replace(0);
    }

    fn arrive(&self) {
        self.arrived.send_modify(|arrived| *arrived += 1);
    }
}

impl IdentityAccountDeleter for RacingDeleter {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        self.arrive();
        let mut arrived = self.arrived.subscribe();
        let waited = arrived.wait_for(|arrived| *arrived >= RACERS).await;
        if waited.is_err() || self.fails.load(Ordering::SeqCst) {
            Err(IdentityDeletionError::Retryable)
        } else {
            Ok(())
        }
    }
}

/// Names operations and keys alike on both sides of the comparison.
///
/// When two unused keys race for one subject, either may win, and the winner decides how later
/// commands of the subject on both keys answer. Until then the keys are interchangeable, so the
/// winner takes the name of the first key from there on. A key belongs to its subject, so a race
/// renames nothing for another one.
struct Names {
    keys: [[usize; KEYS]; SUBJECTS.len()],
    operations: Vec<Uuid>,
}

impl Names {
    fn new() -> Self {
        Self {
            keys: [std::array::from_fn(|index| index); SUBJECTS.len()],
            operations: Vec::new(),
        }
    }

    fn key(&self, subject: usize, name: usize) -> String {
        key(self.keys[subject][name])
    }

    fn is_new(&self, erased: &Erased) -> bool {
        erased
            .as_ref()
            .is_ok_and(|outcome| !self.operations.contains(&outcome.operation_id))
    }

    fn shown(&mut self, erased: Erased) -> String {
        shown(erased.map(|outcome| {
            let known = self
                .operations
                .iter()
                .position(|id| *id == outcome.operation_id);
            let operation = known.unwrap_or_else(|| {
                self.operations.push(outcome.operation_id);
                self.operations.len() - 1
            });
            (outcome.status, operation)
        }))
    }

    fn shown_race(
        &mut self,
        subject: usize,
        names: (usize, usize),
        first: Erased,
        second: Erased,
    ) -> Vec<String> {
        let second_won = matches!(first, Err(ErasureError::ProfileErased)) && self.is_new(&second);
        if second_won {
            self.keys[subject].swap(names.0, names.1);
            return vec![self.shown(second), self.shown(first)];
        }
        let mut results = vec![self.shown(first), self.shown(second)];
        if names.0 == names.1 {
            results.sort();
        }
        results
    }
}

/// The subject of a stored hash. The stores make their own keys, so only names compare.
struct SubjectNames(Vec<(&'static str, Vec<Vec<u8>>)>);

impl SubjectNames {
    fn name(&self, hash: &[u8]) -> &'static str {
        self.0
            .iter()
            .find(|(_, hashes)| hashes.iter().any(|known| known == hash))
            .map_or("a hash of no known key", |(subject, _)| subject)
    }
}

/// An operator's rotation of the hash key, with every pass it needs, at the time `at`.
trait HashKeyRotator {
    async fn rotate_hash_key(&self, at: Timestamp) -> Result<Vec<String>, ManagedKeyError>;
}

impl HashKeyRotator for MemoryErasureStore {
    async fn rotate_hash_key(&self, at: Timestamp) -> Result<Vec<String>, ManagedKeyError> {
        rotate(self.hash_keys().managed(), &self.hash_key_rotation()?, at).await
    }
}

impl HashKeyRotator for PostgresErasureStore {
    async fn rotate_hash_key(&self, at: Timestamp) -> Result<Vec<String>, ManagedKeyError> {
        let rotation = self.hash_keys().rotation(IgnoredKeyChanges)?;
        rotate(self.hash_keys().managed(), &rotation, at).await
    }
}

async fn rotate<S, R, L>(
    keys: &ManagedKeys<S>,
    rotation: &KeyRotation<S, R, L>,
    at: Timestamp,
) -> Result<Vec<String>, ManagedKeyError>
where
    S: KeyRingStore,
    R: SealedRows<S::Step>,
    L: KeyChangeLog<S::Step>,
{
    let mut changes = vec![format!("{:?}", keys.request_rotation().await?)];
    for wait in [ZERO_WAIT, ACTIVATION, RETIRED] {
        let report = rotation.pass(PassTime::At(at + wait)).await?;
        changes.extend(
            report
                .changes
                .iter()
                .map(|change| format!("{} {:?}", change.version, change.kind)),
        );
    }
    Ok(changes)
}

/// An operator's requeue of every failed identity job. Returns how many it requeued.
trait OperatorRequeue {
    async fn requeue_failed_jobs(&self) -> Result<usize, Box<dyn Error>>;
}

impl OperatorRequeue for MemoryErasureStore {
    async fn requeue_failed_jobs(&self) -> Result<usize, Box<dyn Error>> {
        let failed: Vec<Uuid> = self
            .jobs()
            .jobs()
            .iter()
            .filter(|job| job.status == JobStatus::Failed)
            .map(|job| job.id)
            .collect();
        if failed.is_empty() {
            return Ok(0);
        }
        let requeued =
            self.requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &failed, Timestamp::now())?;
        Ok(requeued.len())
    }
}

impl OperatorRequeue for PostgresErasureStore {
    async fn requeue_failed_jobs(&self) -> Result<usize, Box<dyn Error>> {
        let failed: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM job_outbox WHERE status = 'failed'")
                .fetch_all(self.pool())
                .await?;
        if failed.is_empty() {
            return Ok(0);
        }
        let requeued = PostgresJobStore::new(self.pool().clone())
            .requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &failed, Timestamp::now())
            .await?;
        Ok(requeued.len())
    }
}

type Erased = Result<ErasureOutcome, ErasureError>;

#[derive(Clone, Copy)]
enum RaceStart {
    FirstKey,
    SecondKey,
}

struct Runner<S, P, J> {
    store: S,
    service: ErasureService<Arc<RacingDeleter>, NoAuditEvents, S>,
    handler: IdentityDeletionHandler<Arc<RacingDeleter>, S>,
    jobs: J,
    product: P,
    deleter: Arc<RacingDeleter>,
    names: Names,
    race_start: RaceStart,
    next_rotation: Timestamp,
}

impl<S, P, J> Runner<S, P, J>
where
    S: ErasureStore + OperatorRequeue + HashKeyRotator + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    P: ProductErasure<S::UnitOfWork>,
    J: JobStore,
{
    fn new(store: S, jobs: J, product: P, race_start: RaceStart) -> Result<Self, ErasureError> {
        let deleter = Arc::new(RacingDeleter::new());
        Ok(Self {
            store: store.clone(),
            service: ErasureService::new(store.clone(), retention(&deleter))?,
            handler: IdentityDeletionHandler::new(store, PROVIDER.into(), Arc::clone(&deleter)),
            jobs,
            product,
            deleter,
            names: Names::new(),
            race_start,
            next_rotation: Timestamp::now() + BETWEEN_ROTATIONS,
        })
    }

    async fn erase(&self, subject: usize, login: Option<Timestamp>, key: &str) -> Erased {
        let erased = self
            .service
            .erase(SUBJECTS[subject], login, key, &self.product)
            .await;
        self.deleter.arrive();
        erased
    }

    async fn run(&mut self, command: &Command) -> Vec<String> {
        match *command {
            Command::Erase {
                subject,
                key,
                signed_in_again,
                inline_fails,
            } => {
                self.deleter.alone(inline_fails);
                let login =
                    signed_in_again.then(|| Timestamp::now() + SignedDuration::from_hours(1));
                let erased = self
                    .erase(subject, login, &self.names.key(subject, key))
                    .await;
                vec![self.names.shown(erased)]
            }
            Command::Concurrent {
                subject,
                keys,
                inline_fails,
            } => {
                self.deleter.race(inline_fails);
                let (first_key, second_key) = (
                    self.names.key(subject, keys.0),
                    self.names.key(subject, keys.1),
                );
                let first = self.erase(subject, None, &first_key);
                let second = self.erase(subject, None, &second_key);
                let (first, second) = match self.race_start {
                    RaceStart::FirstKey => tokio::join!(first, second),
                    RaceStart::SecondKey => {
                        let (second, first) = tokio::join!(second, first);
                        (first, second)
                    }
                };
                self.names.shown_race(subject, keys, first, second)
            }
            Command::RunJob { fails } => {
                self.deleter.alone(fails);
                vec![run_job(&self.jobs, &self.handler).await]
            }
            Command::Requeue => vec![shown(self.store.requeue_failed_jobs().await)],
            Command::RotateHashKey => {
                let at = self.next_rotation;
                self.next_rotation = at + BETWEEN_ROTATIONS;
                vec![shown(self.store.rotate_hash_key(at).await)]
            }
        }
    }
}

/// Claims the next identity job at a time past every retry delay and runs the handler on it
/// the way the job runner does.
async fn run_job<S: ErasureStore, J: JobStore>(
    jobs: &J,
    handler: &IdentityDeletionHandler<Arc<RacingDeleter>, S>,
) -> String {
    let now = Timestamp::now() + SignedDuration::from_hours(1);
    let claimed = jobs
        .claim(WORKER, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
        .await;
    let job = match claimed {
        Ok(Some(job)) => job,
        other => return format!("claim: {}", shown(other.map(|job| job.is_some()))),
    };
    let lease = JobLease::of(&job, WORKER);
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

type NamedRows = (
    Vec<(&'static str, i32, ErasureState)>,
    Vec<(&'static str, i32)>,
);

/// Both stores' rows with the subject in place of its hash.
fn named(
    names: &SubjectNames,
    operations: &[(Vec<u8>, i32, ErasureState)],
    fences: &[(Vec<u8>, i32)],
) -> NamedRows {
    let mut operations: Vec<_> = operations
        .iter()
        .map(|(hash, version, state)| (names.name(hash), *version, *state))
        .collect();
    let mut fences: Vec<_> = fences
        .iter()
        .map(|(hash, version)| (names.name(hash), *version))
        .collect();
    operations.sort();
    fences.sort();
    (operations, fences)
}

struct Memory {
    store: MemoryErasureStore,
    product: MemoryProfiles,
    runner: Runner<MemoryErasureStore, MemoryProfiles, MemoryJobStore>,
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
    async fn new(race_start: RaceStart) -> Result<Self, Box<dyn Error>> {
        let jobs = MemoryJobStore::new();
        let store = started_memory_store(jobs.clone()).await?;
        let profiles = SUBJECTS.map(str::to_owned).into_iter().collect();
        let product = MemoryProfiles(Arc::new(Mutex::new(profiles)));
        let runner = Runner::new(store.clone(), jobs, product.clone(), race_start)?;
        Ok(Self {
            store,
            product,
            runner,
        })
    }

    fn stored(&self) -> Result<Stored, ErasureError> {
        let names = SUBJECTS
            .iter()
            .map(|subject| Ok((*subject, self.store.subject_hashes(subject)?)))
            .collect::<Result<_, ErasureError>>()?;
        let snapshot = self.store.snapshot();
        let (operations, fences) =
            named(&SubjectNames(names), &snapshot.operations, &snapshot.fences);
        Ok(Stored {
            operations,
            fences,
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
        })
    }
}

impl DifferentialSubject<Command> for Memory {
    type Output = Result<Observed, String>;

    async fn apply(&mut self, command: &Command) -> Result<Observed, String> {
        Ok(Observed {
            results: self.runner.run(command).await,
            stored: self.stored().map_err(|error| error.to_string())?,
        })
    }
}

struct Postgres {
    _database: TestDatabase,
    pool: PgPool,
    store: PostgresErasureStore,
    runner: Runner<PostgresErasureStore, PostgresProfiles, PostgresJobStore>,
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

const MIGRATIONS: [&str; 21] = [
    baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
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
    baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
    baukit_erasure::POSTGRES_MIGRATION_SQL,
    baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
    baukit_erasure::POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL,
    baukit_erasure::POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL,
    baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
    baukit_erasure::POSTGRES_JOB_TRIGGER_MIGRATION_SQL,
    baukit_erasure::POSTGRES_CANCELLED_JOB_MIGRATION_SQL,
    baukit_erasure::POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL,
    baukit_erasure::POSTGRES_SUBJECT_KEYS_MIGRATION_SQL,
];

impl Postgres {
    async fn from_database(database: TestDatabase) -> Result<Self, Box<dyn Error>> {
        let pool = PgPoolOptions::new()
            .max_connections(PG_CONNECTIONS)
            .connect(database.connection_url())
            .await?;
        let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
        let jobs = PostgresJobStore::new(pool.clone());
        let runner = Runner::new(store.clone(), jobs, PostgresProfiles, RaceStart::FirstKey)?;
        Ok(Self {
            _database: database,
            pool,
            store,
            runner,
        })
    }

    async fn create_local_template(
        databases: &PostgresTestDatabases,
    ) -> Result<PostgresTestDatabase, Box<dyn Error>> {
        let template = databases.create().await?;
        let mut connection = PgConnection::connect(template.connection_url()).await?;
        for migration in MIGRATIONS {
            sqlx::raw_sql(migration).execute(&mut connection).await?;
        }
        sqlx::raw_sql(
            "CREATE TABLE profiles (subject TEXT PRIMARY KEY); \
             INSERT INTO profiles VALUES ('alice'), ('bob');",
        )
        .execute(&mut connection)
        .await?;
        connection.close().await?;
        Ok(template)
    }

    async fn stored(&self) -> Result<Stored, Box<dyn Error>> {
        let mut names = Vec::new();
        for subject in SUBJECTS {
            names.push((subject, self.store.subject_hashes(subject).await?));
        }
        let operations: Vec<(Vec<u8>, i32, String)> =
            sqlx::query_as("SELECT subject_hash, key_version, state FROM erasure_operations")
                .fetch_all(&self.pool)
                .await?;
        let operations: Vec<(Vec<u8>, i32, ErasureState)> = operations
            .into_iter()
            .map(|(hash, version, state)| {
                serde_json::from_value(serde_json::Value::String(state))
                    .map(|state| (hash, version, state))
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))
            })
            .collect::<Result<_, _>>()?;
        let fences = sqlx::query_as("SELECT subject_hash, key_version FROM erasure_fences")
            .fetch_all(&self.pool)
            .await?;
        let (operations, fences) = named(&SubjectNames(names), &operations, &fences);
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
            operations,
            fences,
            jobs,
            profiles,
        })
    }
}

impl DifferentialSubject<Command> for Postgres {
    type Output = Result<Observed, String>;

    async fn apply(&mut self, command: &Command) -> Result<Observed, String> {
        let results = self.runner.run(command).await;
        let stored = self.stored().await.map_err(|error| error.to_string())?;
        Ok(Observed { results, stored })
    }
}

/// The streams PostgreSQL runs, on two memory stores whose races start with opposite keys.
#[tokio::test]
async fn the_winner_of_a_race_never_changes_the_comparison() -> Result<(), Box<dyn Error>> {
    let config = DifferentialConfig {
        first_seed: 1,
        seeds: 256,
        steps: STEPS,
    };
    check_differential(
        config,
        || generate,
        async || {
            Memory::new(RaceStart::FirstKey)
                .await
                .map_err(|error| error.to_string())
        },
        async || {
            Memory::new(RaceStart::SecondKey)
                .await
                .map_err(|error| error.to_string())
        },
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Docker PostgreSQL"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), Box<dyn Error>> {
    let config = DifferentialConfig {
        first_seed: 1,
        seeds: 8,
        steps: STEPS,
    };
    let use_shared_template = std::env::var(SHARED_SERVER_URL_VAR)
        .ok()
        .is_some_and(|value| !value.is_empty())
        && std::env::var("BAUKIT_TEST_DATABASE_URL")
            .ok()
            .is_none_or(|value| value.is_empty());
    let local_template = if use_shared_template {
        None
    } else {
        let container = baukit_test::start_postgres().await?;
        let databases = PostgresTestDatabases::new(container.connection_url());
        let template = Postgres::create_local_template(&databases).await?;
        Some((container, databases, template))
    };
    check_differential(
        config,
        || generate,
        async || {
            let database = match &local_template {
                Some((_, databases, template)) => TestDatabase::Cloned(
                    databases
                        .create_from_template(&template.as_template())
                        .await
                        .map_err(|error| error.to_string())?,
                ),
                None => postgres_database::migrated_database()
                    .await
                    .map_err(|error| error.to_string())?,
            };
            Postgres::from_database(database)
                .await
                .map_err(|error| error.to_string())
        },
        async || {
            Memory::new(RaceStart::FirstKey)
                .await
                .map_err(|error| error.to_string())
        },
    )
    .await?;
    Ok(())
}

async fn record_pending_operation(store: &impl ErasureStore) -> Result<Uuid, Box<dyn Error>> {
    let operation_id = Uuid::new_v4();
    let mut work = store.begin().await?;
    let pending = ErasureOutcome {
        status: ErasureState::Pending,
        operation_id,
        completed_at: None,
    };
    store
        .record_operation(&mut work, SUBJECTS[0], &key(0), &pending)
        .await?;
    let payload = serde_json::json!({ "operationId": operation_id });
    store
        .enqueue_job(&mut work, NewJob::new(IDENTITY_DELETE_JOB_TYPE, payload, 1))
        .await?;
    store.commit(work).await?;
    Ok(operation_id)
}

async fn assert_failed_operation_never_completes(
    store: &impl ErasureStore,
    jobs: &impl JobStore,
) -> Result<(), Box<dyn Error>> {
    let operation_id = record_pending_operation(store).await?;
    let now = Timestamp::now() + SignedDuration::from_hours(1);
    let claimed = jobs
        .claim(WORKER, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no identity job to claim")?;
    let lease = JobLease::of(&claimed, WORKER);
    jobs.record_failure(&lease, false, now, "rejected", now)
        .await?;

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
    let store = Memory::new(RaceStart::FirstKey).await?.store;
    assert_failed_operation_never_completes(&store, store.jobs()).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_store_never_completes_a_failed_operation() -> Result<(), Box<dyn Error>> {
    let postgres = Postgres::from_database(postgres_database::migrated_database().await?).await?;
    let jobs = PostgresJobStore::new(postgres.pool.clone());
    assert_failed_operation_never_completes(&postgres.store, &jobs).await
}

const SKIP_COMPLETION: &str = "CREATE FUNCTION skip_completion() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END; $$; CREATE TRIGGER skip_completion BEFORE UPDATE ON erasure_operations FOR EACH ROW EXECUTE FUNCTION skip_completion();";

/// The trigger leaves what a requeue leaves when it commits between the two statements of
/// `complete`: an update that changed no row, and an operation that is pending again.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn postgres_completion_lost_to_a_requeue_is_not_a_failed_operation()
-> Result<(), Box<dyn Error>> {
    let postgres = Postgres::from_database(postgres_database::migrated_database().await?).await?;
    let operation_id = record_pending_operation(&postgres.store).await?;
    sqlx::raw_sql(SKIP_COMPLETION)
        .execute(&postgres.pool)
        .await?;
    let mut work = postgres.store.begin().await?;
    let refused = postgres.store.complete(&mut work, operation_id).await;
    assert!(
        matches!(
            refused,
            Err(ErasureError::Database(sqlx::Error::RowNotFound))
        ),
        "{refused:?}"
    );
    Ok(())
}
