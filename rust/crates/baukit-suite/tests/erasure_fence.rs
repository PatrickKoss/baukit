//! Suite and platform writes of a profile whose erasure has committed.

use std::{error::Error, sync::Arc, time::Duration};

use baukit_erasure::{
    PostgresErasureStore, WriteFence, begin_fenced_write, test_support::started_hash_keys,
    with_system_writes, with_write_fence,
};
use baukit_suite::{
    adapters::postgres::PostgresSuiteLinkStore,
    platform::{
        EntitlementCache as _, EntitlementEventHandler, EntitlementSnapshot, EntitlementSource,
        EntitlementSourceError, Entitlements, EventContext, PLATFORM_MIGRATION_SQL, PlatformEvent,
        PlatformEventDecoder, PlatformEventHandler, PlatformInbox as _, PostgresEntitlementCache,
        PostgresPlatformInbox, ReceiptOutcome,
    },
    ports::{SuiteLinkStore as _, SuiteStoreError},
};
use baukit_telemetry::testing::TraceCapture;
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Mutex;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SUBJECT: &str = "alice";
const PRODUCT: &str = "product";
const HOUR: i64 = 3600;
const NO_WAIT: Duration = Duration::from_secs(5);

struct Hub(Mutex<(u64, &'static str)>);

impl EntitlementSource for Hub {
    async fn pull(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        let (revision, tier) = *self.0.lock().await;
        Ok(EntitlementSnapshot {
            subject: subject.to_owned(),
            product_id: product_id.to_owned(),
            tier: tier.to_owned(),
            features: Vec::new(),
            revision,
            valid_until: Timestamp::now().as_second() + HOUR,
            grace_until: None,
        })
    }
}

struct Ignored;

impl PlatformEventHandler for Ignored {
    type Prepared = baukit_suite::platform::Unprepared;

    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut baukit_suite::platform::EventContext<'_>,
    ) -> Result<(), baukit_suite::platform::PlatformError> {
        Ok(())
    }
}

struct World {
    _database: PostgresTestContainer,
    pool: PgPool,
    erasures: PostgresErasureStore,
    cache: Arc<PostgresEntitlementCache>,
    hub: Arc<Hub>,
    login: Option<Timestamp>,
}

impl World {
    async fn new() -> TestResult<Self> {
        let database = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(database.connection_url()).await?;
        for migration in [
            baukit_jobs::POSTGRES_MIGRATION_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
            baukit_erasure::POSTGRES_MIGRATION_SQL,
            baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
            PLATFORM_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        let erasures = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
        let cache = PostgresEntitlementCache::new(pool.clone(), erasures.clone());
        Ok(Self {
            _database: database,
            pool,
            erasures,
            cache: Arc::new(cache),
            hub: Arc::new(Hub(Mutex::new((1, "pro")))),
            login: Some(Timestamp::now() - SignedDuration::from_mins(5)),
        })
    }

    async fn erase(&self) -> TestResult {
        let mut erasure = self.pool.begin().await?;
        self.erasures.fence_subject(&mut erasure, SUBJECT).await?;
        PostgresEntitlementCache::forget_in_transaction(SUBJECT, &mut erasure).await?;
        erasure.commit().await?;
        Ok(())
    }

    async fn request<F: Future>(&self, login: Option<Timestamp>, request: F) -> F::Output {
        let fence = WriteFence::new(self.erasures.clone(), SUBJECT, login);
        with_write_fence(fence, request).await
    }

    fn entitlements(&self) -> Entitlements<PostgresEntitlementCache, Hub> {
        Entitlements::hub(
            PRODUCT.to_owned(),
            Arc::clone(&self.cache),
            Arc::clone(&self.hub),
        )
    }

    async fn read_tier(&self, login: Option<Timestamp>) -> TestResult<String> {
        let entitlements = self.entitlements();
        let now = Timestamp::now().as_second();
        let read = self.request(login, entitlements.read(SUBJECT, now)).await?;
        Ok(read.snapshot.tier)
    }

    async fn event(
        &self,
        id: &str,
        revision: u64,
        tier: &'static str,
    ) -> TestResult<ReceiptOutcome> {
        *self.hub.0.lock().await = (revision, tier);
        let now = Timestamp::now();
        let body = serde_json::to_vec(&json!({
            "eventId": id,
            "type": "hub.entitlements.changed",
            "userId": SUBJECT,
            "occurredAt": format!("{now:.0}"),
            "sourceApp": "hub",
            "schemaVersion": 1,
            "payload": {"suiteSubject": SUBJECT, "product": PRODUCT, "revision": revision},
        }))?;
        let event = PlatformEventDecoder::new("hub".to_owned(), None)?.decode(&body, now)?;
        let handler = EntitlementEventHandler::new(
            PRODUCT.to_owned(),
            Arc::clone(&self.cache),
            Arc::clone(&self.hub),
            Arc::new(Ignored),
        );
        Ok(PostgresPlatformInbox::new(self.pool.clone())
            .receive(&event, [7; 32], &handler)
            .await?)
    }

    async fn stored(&self) -> TestResult<Option<(i64, String)>> {
        Ok(
            sqlx::query_as("SELECT revision, tier FROM platform_entitlement_cache")
                .fetch_optional(&self.pool)
                .await?,
        )
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erased_profile_opens_no_suite_transaction() -> TestResult {
    let world = World::new().await?;
    let store = PostgresSuiteLinkStore::new(world.pool.clone());
    let open = || world.request(world.login, store.begin_transaction());
    open().await?.commit().await?;
    world.erase().await?;
    let capture = TraceCapture::install();
    assert!(matches!(open().await, Err(SuiteStoreError::NotFound)));
    let line = capture
        .log_line("suite write refused for a session of an erased profile")
        .ok_or("the refusal was not logged")?;
    assert_eq!(line["level"], "INFO");
    with_system_writes(store.begin_transaction())
        .await?
        .commit()
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_that_ends_after_the_erasure_stores_no_entitlement() -> TestResult {
    let world = World::new().await?;
    world.erase().await?;
    assert_eq!(world.read_tier(world.login).await?, "pro");
    assert_eq!(world.stored().await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_worker_read_that_ends_after_the_erasure_stores_no_entitlement() -> TestResult {
    let world = World::new().await?;
    assert_eq!(
        world.event("before", 1, "pro").await?,
        ReceiptOutcome::Applied
    );
    let seen = world.cache.stored(SUBJECT, PRODUCT).await?;
    let answer = world.hub.pull(SUBJECT, PRODUCT).await?;
    world.erase().await?;
    world.cache.store_after(seen.as_ref(), &answer).await?;
    assert_eq!(world.stored().await?, None);

    let again = Some(Timestamp::now() + SignedDuration::from_secs(1));
    assert_eq!(world.read_tier(again).await?, "pro");
    *world.hub.0.lock().await = (2, "free");
    let changed = world.hub.pull(SUBJECT, PRODUCT).await?;
    world.cache.store(&changed).await?;
    assert_eq!(world.stored().await?, Some((2, "free".to_owned())));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_entitlement_read_inside_an_open_write_does_not_wait() -> TestResult {
    let world = World::new().await?;
    let entitlements = world.entitlements();
    let expired = EntitlementSnapshot {
        valid_until: Timestamp::now().as_second() - HOUR,
        ..world.hub.pull(SUBJECT, PRODUCT).await?
    };
    let reads = async {
        let _write = begin_fenced_write(&world.pool).await?;
        let now = Timestamp::now().as_second();
        let first = entitlements.read(SUBJECT, now).await?;
        assert_eq!(first.snapshot.tier, "pro");
        assert_eq!(world.stored().await?, None);

        let mut other = world.pool.acquire().await?;
        PostgresEntitlementCache::store_in_transaction(&expired, &mut other).await?;
        *world.hub.0.lock().await = (2, "free");
        let second = entitlements.read(SUBJECT, now).await?;
        assert_eq!(second.snapshot.tier, "free");
        assert_eq!(world.stored().await?, Some((2, "free".to_owned())));
        Ok::<_, Box<dyn Error>>(())
    };
    tokio::time::timeout(NO_WAIT, world.request(world.login, reads)).await?
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_after_the_erasure_is_handled_and_stores_nothing() -> TestResult {
    let world = World::new().await?;
    assert_eq!(
        world.event("before", 1, "pro").await?,
        ReceiptOutcome::Applied
    );
    assert_eq!(world.stored().await?, Some((1, "pro".to_owned())));
    world.erase().await?;

    let capture = TraceCapture::install();
    assert_eq!(
        world.event("late", 2, "pro").await?,
        ReceiptOutcome::Applied
    );
    assert_eq!(
        world.event("late", 2, "pro").await?,
        ReceiptOutcome::Duplicate
    );
    assert_eq!(world.stored().await?, None);
    let alarms: Vec<_> = capture
        .log_lines()
        .into_iter()
        .filter(|line| line["level"] == "WARN" || line["level"] == "ERROR")
        .collect();
    assert!(alarms.is_empty(), "{alarms:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn events_reach_a_person_who_signed_in_again() -> TestResult {
    let world = World::new().await?;
    world.erase().await?;
    let again = Some(Timestamp::now() + SignedDuration::from_secs(1));
    assert_eq!(world.read_tier(again).await?, "pro");
    assert_eq!(world.stored().await?, Some((1, "pro".to_owned())));
    assert_eq!(
        world.event("revoked", 2, "free").await?,
        ReceiptOutcome::Applied
    );
    assert_eq!(world.stored().await?, Some((2, "free".to_owned())));
    assert_eq!(world.read_tier(again).await?, "free");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_late_read_of_the_erased_session_revokes_the_row_of_the_new_login() -> TestResult {
    let world = World::new().await?;
    world.erase().await?;
    let again = Some(Timestamp::now() + SignedDuration::from_secs(1));
    assert_eq!(world.read_tier(again).await?, "pro");

    *world.hub.0.lock().await = (2, "free");
    let revoked = world.hub.pull(SUBJECT, PRODUCT).await?;
    world
        .request(world.login, world.cache.store(&revoked))
        .await?;
    assert_eq!(world.stored().await?, Some((2, "free".to_owned())));
    assert_eq!(world.read_tier(again).await?, "free");
    Ok(())
}

/// Two answers "pro" that were pulled before the erasure and arrive after it, by a read of the
/// erased session and by an event.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn held_answers_create_no_row_after_the_erasure_and_undo_no_later_one() -> TestResult {
    let world = World::new().await?;
    let held = world.hub.pull(SUBJECT, PRODUCT).await?;
    let free = EntitlementSnapshot {
        tier: "free".into(),
        features: Vec::new(),
        ..held.clone()
    };
    world.cache.store_after(None, &free).await?;
    assert_eq!(world.stored().await?, Some((1, "free".to_owned())));
    world.erase().await?;
    let arrive = async || -> TestResult {
        world
            .request(world.login, world.cache.store_after(None, &held))
            .await?;
        let mut inbox = world.pool.begin().await?;
        let mut context = EventContext::with_postgres(&mut inbox);
        world
            .cache
            .store_after_in_context(None, &held, &mut context)
            .await?;
        inbox.commit().await?;
        Ok(())
    };
    arrive().await?;
    assert_eq!(world.stored().await?, None);

    *world.hub.0.lock().await = (2, "free");
    let again = Some(Timestamp::now() + SignedDuration::from_secs(1));
    assert_eq!(world.read_tier(again).await?, "free");
    arrive().await?;
    assert_eq!(world.stored().await?, Some((2, "free".to_owned())));
    assert_eq!(world.read_tier(again).await?, "free");
    Ok(())
}
