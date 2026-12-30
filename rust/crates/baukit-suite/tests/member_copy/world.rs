use std::{error::Error, sync::Arc, time::Duration};

use baukit_erasure::{PostgresErasureStore, test_support::started_hash_keys};
use baukit_jobs::{
    JobCancellation, JobError, JobHandler as _, JobLease, JobStore as _, PostgresJobStore,
};
use baukit_ratelimit::InMemoryRateLimitStore;
use baukit_suite::platform::{
    EventContext, EventWriteGuard, OrganizationRole, PLATFORM_MIGRATION_SQL, PlatformError,
    PlatformEvent, PlatformEventDecoder, PlatformEventHandler, PlatformInbox as _,
    PostgresPlatformInbox, ReceiptOutcome, SubjectAccounts, Unprepared,
    member_copy::{
        FakeDirectory, MEMBER_JOB_TYPES, MemberChange, MemberCopy, MemberCopyHandler,
        MemberCopySettings, MemberJobs, MemberProjection, PLATFORM_MEMBER_COPY_MIGRATION_SQL,
    },
};
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::task::JoinHandle;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;
pub type Copy = MemberCopy<FakeDirectory, Accounts, ProductRows, InMemoryRateLimitStore>;

pub const ACME: Uuid = Uuid::from_u128(0x0a);
pub const UMBRELLA: Uuid = Uuid::from_u128(0x0b);
pub const LEASE: Duration = Duration::from_secs(60);
/// Lets a test read as often as it likes.
pub const NO_LIMIT: u64 = 1_000_000;
const MOST_JOBS: usize = 200;
const LOCK_POLL: Duration = Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;
const PRODUCT_SQL: &str = "CREATE TABLE accounts (subject text PRIMARY KEY);
    CREATE TABLE product_members (
        organization_id uuid NOT NULL,
        subject text NOT NULL,
        role text NOT NULL,
        PRIMARY KEY (organization_id, subject)
    );";

#[derive(Clone)]
pub struct Accounts;

impl SubjectAccounts for Accounts {
    async fn has_account(
        &self,
        connection: &mut PgConnection,
        subject: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts WHERE subject = $1)")
            .bind(subject)
            .fetch_one(connection)
            .await
    }
}

/// Keeps the product's own table of members.
pub struct ProductRows;

impl MemberProjection for ProductRows {
    async fn apply(
        &self,
        connection: &mut PgConnection,
        change: &MemberChange<'_>,
    ) -> Result<(), sqlx::Error> {
        let query = match *change {
            MemberChange::Listed {
                organization,
                subject,
                role,
            } => sqlx::query(
                "INSERT INTO product_members VALUES ($1, $2, $3)
                 ON CONFLICT (organization_id, subject) DO UPDATE SET role = excluded.role",
            )
            .bind(organization)
            .bind(subject)
            .bind(format!("{role:?}").to_lowercase()),
            MemberChange::Gone {
                organization,
                subject,
            } => sqlx::query(
                "DELETE FROM product_members WHERE organization_id = $1 AND subject = $2",
            )
            .bind(organization)
            .bind(subject),
        };
        query.execute(connection).await?;
        Ok(())
    }
}

/// The product has no handler of its own for these events.
pub struct Nothing;

impl PlatformEventHandler for Nothing {
    type Prepared = Unprepared;

    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

pub struct World {
    _database: PostgresTestContainer,
    pub pool: PgPool,
    pub hub: FakeDirectory,
    pub copy: Arc<Copy>,
    pub store: PostgresJobStore,
    pub erasures: PostgresErasureStore,
}

pub fn settings() -> MemberCopySettings {
    MemberCopySettings {
        calls_per_minute: NO_LIMIT,
        ..MemberCopySettings::default()
    }
}

pub fn seat(organization: Uuid, person: &str) -> Value {
    json!({
        "organizationId": organization,
        "product": "hebkit",
        "suiteSubject": person,
        "assigned": true,
    })
}

pub fn membership(organization: Uuid, person: &str) -> Value {
    json!({
        "organizationId": organization,
        "suiteSubject": person,
        "status": "active",
        "accountRole": "member",
    })
}

/// Receives one event of the hub in the inbox of the product.
pub async fn deliver<D, P, S>(
    pool: &PgPool,
    copy: &Arc<MemberCopy<D, Accounts, P, S>>,
    kind: &str,
    user: &str,
    payload: Value,
) -> TestResult
where
    D: Send + Sync + 'static,
    P: Send + Sync + 'static,
    S: Send + Sync + 'static,
{
    let body = serde_json::to_vec(&json!({
        "eventId": Uuid::new_v4(),
        "type": format!("hub.{kind}"),
        "userId": user,
        "occurredAt": format!("{:.3}", Timestamp::now()),
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": payload,
    }))?;
    let event =
        PlatformEventDecoder::new("hub".to_owned(), None)?.decode(&body, Timestamp::now())?;
    let handler = MemberCopyHandler::new(Arc::clone(copy), Arc::new(Nothing));
    let inbox = PostgresPlatformInbox::new(pool.clone());
    let outcome = inbox.receive(&event, [7; 32], &handler).await?;
    assert_eq!(outcome, ReceiptOutcome::Applied);
    Ok(())
}

impl World {
    pub async fn new() -> TestResult<Self> {
        Self::with(settings()).await
    }

    pub async fn with(settings: MemberCopySettings) -> TestResult<Self> {
        let database = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(database.connection_url()).await?;
        for migration in [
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
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
            PLATFORM_MIGRATION_SQL,
            PLATFORM_MEMBER_COPY_MIGRATION_SQL,
            PRODUCT_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        let erasures = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
        let store = PostgresJobStore::new(pool.clone());
        let hub = FakeDirectory::new(1);
        let copy = Arc::new(MemberCopy::new(
            store.clone(),
            EventWriteGuard::new(erasures.clone(), Accounts),
            hub.clone(),
            ProductRows,
            InMemoryRateLimitStore::default(),
            settings,
        ));
        Ok(Self {
            _database: database,
            pool,
            hub,
            copy,
            store,
            erasures,
        })
    }

    pub async fn allow(&self, organization: Uuid, people: &[&str]) {
        for person in people {
            let member = OrganizationRole::Member;
            self.hub.allow(organization, person, member).await;
        }
    }

    async fn receive(&self, kind: &str, user: &str, payload: Value) -> TestResult {
        deliver(&self.pool, &self.copy, kind, user, payload).await
    }

    /// Delivers an event about the seat of `person`. What it says does not matter.
    pub async fn seat_event(&self, organization: Uuid, person: &str) -> TestResult {
        self.receive("seat.changed", person, seat(organization, person))
            .await
    }

    pub async fn membership_event(&self, organization: Uuid, person: &str) -> TestResult {
        let payload = membership(organization, person);
        self.receive("organization.membership_changed", person, payload)
            .await
    }

    pub async fn organization_event(&self, organization: Uuid) -> TestResult {
        let payload = json!({ "organizationId": organization, "revision": 1 });
        self.receive("organization.updated", &organization.to_string(), payload)
            .await
    }

    /// Asks for a listing as the sweep does.
    pub async fn ask_for_listing(&self, organization: Uuid) -> TestResult {
        let mut connection = self.pool.acquire().await?;
        self.copy
            .request_organization(&mut connection, organization)
            .await?;
        Ok(())
    }

    /// Runs the job that is due next, on the clock of `now`.
    pub async fn run_job_at(&self, now: Timestamp) -> TestResult<Option<Result<(), JobError>>> {
        let worker = Uuid::new_v4().to_string();
        let claimed = self
            .store
            .claim(&worker, MEMBER_JOB_TYPES, now, LEASE)
            .await?;
        let Some(job) = claimed else {
            return Ok(None);
        };
        let lease = JobLease::of(&job, &worker);
        let cancellation = JobCancellation::detached(lease.clone());
        let jobs = MemberJobs::new(Arc::clone(&self.copy));
        let result = jobs.handle(&job, cancellation).await;
        if let Err(error) = &result {
            let retry_at = now + SignedDuration::from_mins(1);
            self.store
                .record_failure(&lease, error.is_retryable(), retry_at, "failed", now)
                .await?;
        }
        Ok(Some(result))
    }

    pub async fn run_job(&self) -> TestResult<Option<Result<(), JobError>>> {
        self.run_job_at(Timestamp::now()).await
    }

    /// Runs jobs until no more are due. Every one has to succeed.
    pub async fn run_jobs(&self) -> TestResult {
        for _ in 0..MOST_JOBS {
            match self.run_job().await? {
                Some(result) => result?,
                None => return Ok(()),
            }
        }
        Err("the jobs do not end".into())
    }

    /// Runs the next job beside the test.
    pub fn start_job(self: &Arc<Self>) -> JoinHandle<Result<(), String>> {
        let world = Arc::clone(self);
        tokio::spawn(async move {
            let result = world.run_job().await.map_err(|error| error.to_string())?;
            result.transpose().map_err(|error| error.to_string())?;
            Ok(())
        })
    }

    /// The copy, which has to agree with the product's own table.
    pub async fn members(&self, organization: Uuid) -> TestResult<Vec<String>> {
        let (copy, product): (Vec<String>, Vec<String>) = sqlx::query_as(
            "SELECT ARRAY(SELECT suite_subject FROM platform_members
                          WHERE organization_id = $1 ORDER BY 1),
                    ARRAY(SELECT subject FROM product_members
                          WHERE organization_id = $1 ORDER BY 1)",
        )
        .bind(organization)
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(copy, product);
        Ok(copy)
    }

    pub async fn open_requests(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar("SELECT count(*) FROM platform_member_requests")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn create_account(&self, person: &str) -> TestResult {
        sqlx::query("INSERT INTO accounts VALUES ($1)")
            .bind(person)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes and fences `person` as a product does in `ProductErasure::erase`.
    pub async fn erase(&self, person: &str) -> TestResult {
        let mut erasure = self.pool.begin().await?;
        self.erasures.fence_subject(&mut erasure, person).await?;
        self.copy.erase(&mut erasure, person).await?;
        for delete in [
            "DELETE FROM product_members WHERE subject = $1",
            "DELETE FROM accounts WHERE subject = $1",
        ] {
            sqlx::query(delete)
                .bind(person)
                .execute(&mut *erasure)
                .await?;
        }
        Ok(erasure.commit().await?)
    }

    pub async fn someone_waits_for_a_lock(&self) -> TestResult {
        for _ in 0..LOCK_POLLS {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&self.pool)
            .await?;
            if waiting {
                return Ok(());
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
        Err("nobody waits for a lock".into())
    }
}
