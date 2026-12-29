//! Profile erasure on both erasure stores. `check_profile_erasure` holds every assertion. It
//! runs on `MemoryErasureStore` in the unit tier and on PostgreSQL in the Docker tier. A
//! product adds its tables to `seed` and `rows` and to both erasure implementations.

use std::{error::Error, sync::Arc, time::Duration};

use baukit_audit::NoAuditEvents;
use baukit_auth::access::Selection;
use baukit_data_subject::consent::{
    ConsentChange, ConsentDecision, ConsentSource, ConsentStore, InMemoryConsentStore,
    PolicyVersion, PostgresConsentStore, Purpose,
};
use baukit_erasure::{
    ErasureAudit, ErasureError, ErasureOutcome, ErasurePreflight, ErasureService, ErasureState,
    ErasureStore, IDENTITY_DELETE_JOB_TYPE, IdentityDeletionError, IdentityDeletionHandler,
    IdentityRetention, MemoryErasureStore, MemoryUnitOfWork, PgUnitOfWork, PostgresErasureStore,
    ProductErasure, test_support::started_memory_store,
};
use baukit_jobs::{
    JobCancellation, JobHandler as _, JobLease, JobStore, MemoryJobStore, PostgresJobStore,
    StoreError,
};
use baukit_test::{FakeIdentityAccountDeleter, TraceCapture};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

use crate::support::{database, erasure, sessions};

use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::profile_erasure;
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_postgres::PostgresItemRepository;

const ERASED: &str = "erased-subject";
const KEPT: &str = "kept-subject";
const ROLLED_BACK: &str = "rolled-back-subject";
const PROVIDER_DOWN: &str = "provider-down-subject";
const ERASE_KEY: &str = "profile-erase-key-01";
const ROLLED_BACK_KEY: &str = "profile-erase-key-02";
const PROVIDER_DOWN_KEY: &str = "profile-erase-key-03";
const PROVIDER: &str = "keycloak";
const WORKER: &str = "profile-erasure-worker";
const LEASE: Duration = Duration::from_secs(60);

/// One erasure store with the product rows its erasure deletes.
struct World<S, P, I, C> {
    store: S,
    product: P,
    items: I,
    consents: C,
}

#[derive(Debug, PartialEq, Eq)]
struct Rows {
    items: usize,
    consents: usize,
}

const SEEDED: Rows = Rows {
    items: 1,
    consents: 1,
};
const GONE: Rows = Rows {
    items: 0,
    consents: 0,
};

impl<S, P, I: ItemRepository, C: ConsentStore> World<S, P, I, C> {
    /// Writes one row of each kind and returns the sync cursor after them.
    async fn seed(&self, subject: &str) -> Result<SyncCursor, Box<dyn Error>> {
        self.items
            .create(
                &sessions::caller(),
                Item::new(Uuid::now_v7(), subject, "item")?,
            )
            .await?;
        let consent = ConsentChange {
            purpose: Purpose::new("analytics")?,
            decision: ConsentDecision::Granted,
            policy_version: PolicyVersion::new("2026-12")?,
            source: ConsentSource::User,
        };
        self.consents
            .record(subject, &[consent], Timestamp::now())
            .await?;
        let page = self.items.pull(subject, pull_after(None)).await?;
        Ok(page.next)
    }

    async fn rows(&self, subject: &str) -> Result<Rows, Box<dyn Error>> {
        Ok(Rows {
            items: self.items.list(subject, Selection::EVERY).await?.len(),
            consents: self.consents.history(subject).await?.len(),
        })
    }
}

fn pull_after(cursor: Option<SyncCursor>) -> ItemPull {
    ItemPull {
        after: cursor.unwrap_or(SyncCursor::after_revision(0)),
        horizon_revision: None,
        limit: std::num::NonZeroUsize::MIN.saturating_add(9),
        device: None,
    }
}

/// Deletes the rows through `P` and then fails, so the unit of work has to roll back.
struct FailsAfterDeleting<P>(P);

impl<U: Send, P: ProductErasure<U>> ProductErasure<U> for FailsAfterDeleting<P> {
    async fn erase(&self, work: &mut U, subject: &str) -> Result<(), sqlx::Error> {
        self.0.erase(work, subject).await?;
        Err(sqlx::Error::WorkerCrashed)
    }
}

async fn check_profile_erasure<S, P, I, C>(world: World<S, P, I, C>) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore + IdentityJobs + Clone,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
    P: ProductErasure<S::UnitOfWork> + Clone,
    I: ItemRepository,
    C: ConsentStore,
{
    let deleter = Arc::new(FakeIdentityAccountDeleter::default());
    let service = ErasureService::new(
        world.store.clone(),
        IdentityRetention::Delete {
            deleter: Arc::clone(&deleter),
            provider_id: PROVIDER.into(),
            inline_timeout: Duration::from_secs(1),
            max_attempts: 3,
        },
    )?;
    let erased_cursor = world.seed(ERASED).await?;
    let kept_cursor = world.seed(KEPT).await?;
    world.seed(ROLLED_BACK).await?;
    world.seed(PROVIDER_DOWN).await?;

    let erased = service
        .erase(ERASED, None, ERASE_KEY, &world.product)
        .await?;
    assert_eq!(erased.status, ErasureState::Completed);
    assert_eq!(world.rows(ERASED).await?, GONE);
    assert_eq!(world.rows(KEPT).await?, SEEDED);
    assert!(world.store.is_fenced(ERASED, None).await?);
    assert!(!world.store.is_fenced(KEPT, None).await?);
    assert!(matches!(
        world
            .items
            .pull(ERASED, pull_after(Some(erased_cursor)))
            .await,
        Err(RepositoryError::ResyncRequired { .. })
    ));
    let kept = world
        .items
        .pull(KEPT, pull_after(Some(kept_cursor)))
        .await?;
    assert!(kept.changes.is_empty());

    let replay = service
        .erase(ERASED, None, ERASE_KEY, &world.product)
        .await?;
    assert_eq!(replay, erased);
    assert_eq!(deleter.calls(), [ERASED]);
    assert_eq!(
        service.preflight(KEPT, None, ERASE_KEY).await?,
        ErasurePreflight::Proceed
    );
    assert_eq!(world.rows(KEPT).await?, SEEDED);

    let failing = FailsAfterDeleting(world.product.clone());
    let rolled_back = service
        .erase(ROLLED_BACK, None, ROLLED_BACK_KEY, &failing)
        .await;
    assert!(matches!(rolled_back, Err(ErasureError::Database(_))));
    assert_eq!(world.rows(ROLLED_BACK).await?, SEEDED);
    assert!(!world.store.is_fenced(ROLLED_BACK, None).await?);

    deleter.push_outcome(Err(IdentityDeletionError::Retryable));
    let pending = service
        .erase(PROVIDER_DOWN, None, PROVIDER_DOWN_KEY, &world.product)
        .await?;
    assert_eq!(pending.status, ErasureState::Pending);
    assert_eq!(world.rows(PROVIDER_DOWN).await?, GONE);
    assert!(world.store.is_fenced(PROVIDER_DOWN, None).await?);
    check_requeue_completes(&world.store, &deleter, &pending).await
}

/// The worker fails the pending operation for good, then an operator requeues its job.
async fn check_requeue_completes<S>(
    store: &S,
    deleter: &Arc<FakeIdentityAccountDeleter>,
    pending: &ErasureOutcome,
) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore + IdentityJobs + Clone,
{
    let now = Timestamp::now() + SignedDuration::from_hours(1);
    let later_login = Some(now);

    deleter.push_outcome(Err(IdentityDeletionError::Permanent));
    let job_id = run_identity_job(store, deleter, now).await?;
    assert_eq!(state_of(store, pending).await?, ErasureState::Failed);
    assert!(store.is_fenced(PROVIDER_DOWN, later_login).await?);

    assert_eq!(store.requeue(job_id, now).await?, [job_id]);
    assert_eq!(state_of(store, pending).await?, ErasureState::Pending);
    run_identity_job(store, deleter, now).await?;
    assert_eq!(state_of(store, pending).await?, ErasureState::Completed);
    assert!(!store.is_fenced(PROVIDER_DOWN, later_login).await?);
    Ok(())
}

async fn state_of<S: ErasureStore>(
    store: &S,
    operation: &ErasureOutcome,
) -> Result<ErasureState, Box<dyn Error>> {
    let receipt = store.status(PROVIDER_DOWN, operation.operation_id).await?;
    Ok(receipt.ok_or("the operation is gone")?.status)
}

/// One worker attempt at `now`, recorded the way the job runner does. Returns the job id.
async fn run_identity_job<S>(
    store: &S,
    deleter: &Arc<FakeIdentityAccountDeleter>,
    now: Timestamp,
) -> Result<Uuid, Box<dyn Error>>
where
    S: ErasureStore + IdentityJobs + Clone,
{
    let jobs = store.identity_jobs();
    let job = jobs
        .claim(WORKER, &[IDENTITY_DELETE_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no identity job to claim")?;
    let lease = JobLease::of(&job, WORKER);
    let handler = IdentityDeletionHandler::new(store.clone(), PROVIDER.into(), Arc::clone(deleter));
    let handled = handler
        .handle(&job, JobCancellation::detached(lease.clone()))
        .await;
    if let Err(error) = handled {
        jobs.record_failure(&lease, error.is_retryable(), now, "failed", now)
            .await?;
    }
    Ok(job.id)
}

/// The job store behind an erasure store and the operator's requeue on it.
trait IdentityJobs {
    type Jobs: JobStore;

    fn identity_jobs(&self) -> Self::Jobs;

    async fn requeue(&self, job_id: Uuid, now: Timestamp) -> Result<Vec<Uuid>, StoreError>;
}

impl IdentityJobs for MemoryErasureStore {
    type Jobs = MemoryJobStore;

    fn identity_jobs(&self) -> MemoryJobStore {
        self.jobs().clone()
    }

    async fn requeue(&self, job_id: Uuid, now: Timestamp) -> Result<Vec<Uuid>, StoreError> {
        self.requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &[job_id], now)
    }
}

impl IdentityJobs for PostgresErasureStore {
    type Jobs = PostgresJobStore;

    fn identity_jobs(&self) -> PostgresJobStore {
        PostgresJobStore::new(self.pool().clone())
    }

    async fn requeue(&self, job_id: Uuid, now: Timestamp) -> Result<Vec<Uuid>, StoreError> {
        self.identity_jobs()
            .requeue_failed_at(IDENTITY_DELETE_JOB_TYPE, &[job_id], now)
            .await
    }
}

/// The memory twin of `PostgresProfileErasure`. Its deletes run when the unit of work commits.
#[derive(Clone)]
struct MemoryProfileErasure {
    items: InMemoryItemRepository,
    consents: InMemoryConsentStore,
}

impl ProductErasure<MemoryUnitOfWork> for MemoryProfileErasure {
    async fn erase(&self, work: &mut MemoryUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        let Self { items, consents } = self.clone();
        let subject = subject.to_owned();
        work.on_commit(move || {
            items.erase(&subject);
            consents.erase(&subject);
        });
        Ok(())
    }
}

#[tokio::test]
async fn profile_erasure_on_the_memory_store() -> Result<(), Box<dyn Error>> {
    let items = InMemoryItemRepository::new();
    let consents = InMemoryConsentStore::default();
    check_profile_erasure(World {
        store: started_memory_store(MemoryJobStore::new()).await?,
        product: MemoryProfileErasure {
            items: items.clone(),
            consents: consents.clone(),
        },
        items,
        consents,
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn profile_erasure_on_postgres() -> Result<(), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let store = fixture.erasure.service.store().clone();
    let pool = store.pool().clone();
    let world = World {
        store,
        product: profile_erasure(pool.clone())?,
        items: PostgresItemRepository::new(pool.clone()),
        consents: PostgresConsentStore::new(pool),
    };
    sessions::system_writes(check_profile_erasure(world)).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_profile_erasure_logs_its_cause_and_no_value() -> Result<(), Box<dyn Error>> {
    const VALUE: &str = "a private note";
    let fixture = erasure::erasure_fixture().await?;
    let pool = fixture.erasure.service.store().pool().clone();
    let items = PostgresItemRepository::new(pool.clone());
    let item = Item::new(Uuid::now_v7(), ERASED, "item")?;
    sessions::system_writes(items.create(&sessions::caller(), item)).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'invalid input: a private note' USING ERRCODE = '22P02'; END $$;
         CREATE TRIGGER refuse BEFORE DELETE ON items FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .execute(&database::owner_pool(&fixture.container).await?)
    .await?;
    let mut work = PgUnitOfWork::new(pool.begin().await?);
    let capture = TraceCapture::install();

    let refused = profile_erasure(pool)?.erase(&mut work, ERASED).await;

    assert!(refused.is_err());
    let lines: Vec<_> = capture
        .log_lines()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("SQLSTATE 22P02")),
        "{lines:#?}"
    );
    assert!(lines.iter().all(|line| !line.contains(VALUE)), "{lines:#?}");
    Ok(())
}
