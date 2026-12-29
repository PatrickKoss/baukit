//! Hub answers that arrive after the event about a newer revision.
//!
//! Two replicas share one entitlement cache. The hub answers a summary at once, and the answer
//! waits at a gate, so the change and its event overtake it.

use std::{
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

use baukit_core::clock::Clock;
use baukit_suite::platform::*;
use jiff::Timestamp;
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const PRODUCT: &str = "bv";
const FEATURE: &str = "bv.privacy";
const STUDIO: Uuid = Uuid::from_u128(0x0a);
const START: i64 = 1_800_000_000;

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).expect("in range")
    }
    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

struct Hub {
    summary: Mutex<OrganizationSummary>,
    holds_next: AtomicBool,
    answered: Notify,
    gate: Notify,
}
impl Hub {
    fn new() -> Self {
        Self {
            summary: Mutex::new(OrganizationSummary {
                organization_id: STUDIO,
                name: None,
                status: OrganizationStatus::Active,
                product_id: PRODUCT.into(),
                tier: "business".into(),
                features: vec![FEATURE.into()],
                paid_quantity: None,
                assigned_seats: 1,
                revision: 5,
                sso_connection_active: false,
                directory_sync_active: false,
            }),
            holds_next: AtomicBool::new(false),
            answered: Notify::new(),
            gate: Notify::new(),
        }
    }
    fn set(&self, revision: u64, status: OrganizationStatus) {
        let mut summary = self.summary.lock().expect("summary");
        summary.revision = revision;
        summary.status = status;
    }
}
impl OrganizationDirectory for Hub {
    async fn summary(&self, _: Uuid) -> Result<OrganizationSummary, OrganizationError> {
        let answer = self.summary.lock().expect("summary").clone();
        if self.holds_next.swap(false, Ordering::SeqCst) {
            self.answered.notify_one();
            self.gate.notified().await;
        }
        Ok(answer)
    }
}
impl OrganizationGrants for Hub {
    async fn subject_organizations(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        Err(OrganizationError::NotFound)
    }
}

struct NoTickets;
impl TicketSource for NoTickets {
    async fn ticket(&self, _: &str) -> Result<String, EntitlementSourceError> {
        Err(EntitlementSourceError::Unavailable)
    }
}
struct NoKeys;
impl TicketJwksSource for NoKeys {
    async fn fetch(&self) -> Result<TicketJwks, TicketError> {
        Err(TicketError::KeysUnavailable)
    }
}
struct NoCredits;
impl Credits for NoCredits {
    async fn reserve(&self, _: &str, _: u64, _: &str) -> Result<CreditHold, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn settle(&self, _: Uuid, _: u64) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn release(&self, _: Uuid) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::Unavailable)
    }
    async fn balance(&self, _: &str) -> Result<CreditBalance, CreditsError> {
        Err(CreditsError::Unavailable)
    }
}
struct Ignore;
impl PlatformEventHandler for Ignore {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

type Plan<C> =
    HubAccountPlan<C, VerifiedTicketSource<NoTickets, NoKeys>, NoCredits, Hub, TestClock>;

struct World<C, I> {
    hub: Arc<Hub>,
    clock: Arc<TestClock>,
    cache: Arc<C>,
    inbox: I,
    replicas: [Arc<Plan<C>>; 2],
}
impl<C: EntitlementCache, I: PlatformInbox> World<C, I> {
    fn new(cache: C, inbox: I) -> TestResult<Self> {
        let hub = Arc::new(Hub::new());
        let clock = Arc::new(TestClock(AtomicI64::new(START)));
        let cache = Arc::new(cache);
        let replica = || -> TestResult<Arc<Plan<C>>> {
            let verifier = TicketVerifier::with_source(
                "https://accounts.example.test".into(),
                PRODUCT.into(),
                Arc::new(NoKeys),
            )?;
            Ok(Arc::new(
                HubAccountPlan::new(
                    PRODUCT.into(),
                    VerifiedTicketSource::new(Arc::new(NoTickets), verifier),
                    Arc::clone(&cache),
                    Arc::new(NoCredits),
                    "https://accounts.example.test/plans",
                )?
                .with_organizations(Arc::clone(&hub))
                .with_clock(Arc::clone(&clock)),
            ))
        };
        Ok(Self {
            replicas: [replica()?, replica()?],
            hub,
            clock,
            cache,
            inbox,
        })
    }

    /// Delivers `organization.updated` for `revision` to the second replica.
    async fn deliver(&self, revision: u64) -> TestResult {
        let body = serde_json::json!({
            "eventId": format!("organization-{revision}"),
            "type": "hub.organization.updated",
            "userId": STUDIO,
            "occurredAt": "2027-01-15T08:00:00Z",
            "sourceApp": "hub",
            "schemaVersion": 1,
            "payload": { "organizationId": STUDIO, "revision": revision }
        });
        let event = PlatformEventDecoder::new("hub".into(), None)?
            .decode(&serde_json::to_vec(&body)?, "2027-01-15T08:00:00Z".parse()?)?;
        let handler =
            MembershipEvictionHandler::new(Arc::clone(&self.replicas[1]), Arc::new(Ignore));
        assert_eq!(
            self.inbox.receive(&event, [7; 32], &handler).await?,
            ReceiptOutcome::Applied
        );
        Ok(())
    }

    async fn a_held_summary_does_not_undo_a_suspension(&self) -> TestResult {
        self.hub.holds_next.store(true, Ordering::SeqCst);
        let plan = Arc::clone(&self.replicas[0]);
        let held = tokio::spawn(async move { plan.organization_refresh(STUDIO).await });
        self.hub.answered.notified().await;

        self.hub.set(6, OrganizationStatus::Suspended);
        self.deliver(6).await?;
        self.hub.gate.notify_one();

        let answer = held.await??;
        let mut seen = vec![(answer.revision, answer.features)];
        for _ in 0..3 {
            for replica in &self.replicas {
                let grant = replica.organization_current(STUDIO).await?;
                seen.push((grant.revision, grant.features));
            }
            self.clock.0.fetch_add(29, Ordering::SeqCst);
        }
        assert!(
            seen.iter().all(|grant| *grant == (6, Vec::new())),
            "a suspended organization got {seen:?}"
        );
        Ok(())
    }

    async fn an_event_leaves_an_expired_row_that_keeps_only_the_revision(&self) -> TestResult {
        let subject = organization_cache_subject(STUDIO);
        let product_id = organization_cache_product(PRODUCT);
        let row = || self.cache.retained(&subject, &product_id);
        let expired = |revision| EntitlementSnapshot {
            subject: subject.clone(),
            product_id: product_id.clone(),
            tier: "free".into(),
            features: Vec::new(),
            revision,
            valid_until: 0,
            grace_until: None,
        };
        self.deliver(6).await?;
        assert_eq!(row().await?, Some(expired(6)));
        assert_eq!(self.cache.get(&subject, &product_id, 0).await?, None);
        self.hub.set(6, OrganizationStatus::Active);
        self.replicas[0].organization_refresh(STUDIO).await?;
        let stored = row().await?;
        self.cache
            .require_revision(&subject, &product_id, 6)
            .await?;
        self.cache
            .require_revision(&subject, &product_id, 5)
            .await?;
        assert_eq!(row().await?, stored);
        self.cache
            .require_revision(&subject, &product_id, 7)
            .await?;
        assert_eq!(row().await?, Some(expired(7)));
        Ok(())
    }

    async fn a_hub_that_stays_behind_the_event_gives_no_grant(&self) -> TestResult {
        self.deliver(6).await?;
        assert_eq!(
            self.replicas[0].organization_current(STUDIO).await,
            Err(PlanError::EntitlementsUnavailable)
        );
        Ok(())
    }

    /// Leaves the row of two answers that nobody can order under the organization's key.
    async fn contest(&self, revision: u64) -> TestResult<EntitlementSnapshot> {
        let free = EntitlementSnapshot {
            subject: organization_cache_subject(STUDIO),
            product_id: organization_cache_product(PRODUCT),
            tier: "free".into(),
            features: Vec::new(),
            revision,
            valid_until: START + FREE_CACHE_TTL_SECONDS,
            grace_until: None,
        };
        let paid = EntitlementSnapshot {
            tier: "business".into(),
            features: vec![FEATURE.into()],
            ..free.clone()
        };
        self.cache.store(&free).await?;
        self.cache.store_after(None, &paid).await?;
        let contested = self.cache.retained(&free.subject, &free.product_id).await?;
        contested.ok_or_else(|| "no contested row".into())
    }

    async fn a_summary_replaces_a_contested_row(&self) -> TestResult {
        let contested = self.contest(5).await?;
        assert!(contested.valid_until < 0, "{contested:?}");
        for replica in &self.replicas {
            let grant = replica.organization_current(STUDIO).await?;
            assert_eq!((grant.revision, grant.features), (5, vec![FEATURE.into()]));
        }
        Ok(())
    }

    async fn a_suspension_replaces_a_contested_row(&self) -> TestResult {
        let contested = self.contest(5).await?;
        let (subject, product_id) = (&contested.subject, &contested.product_id);
        self.cache.require_revision(subject, product_id, 5).await?;
        assert_eq!(self.cache.revision(subject, product_id).await?, 5);
        assert_eq!(self.cache.get(subject, product_id, 0).await?, None);
        self.a_held_summary_does_not_undo_a_suspension().await
    }

    /// The held answer is the row itself or the same plan with less time left.
    async fn a_held_repeat_does_not_shorten_a_paid_row(&self) -> TestResult {
        let paid = |revision, valid_until| EntitlementSnapshot {
            subject: "suite|person".into(),
            product_id: PRODUCT.into(),
            tier: "business".into(),
            features: vec![FEATURE.into()],
            revision,
            valid_until,
            grace_until: Some(valid_until + 60),
        };
        self.cache.store(&paid(4, START)).await?;
        let before = self.cache.stored("suite|person", PRODUCT).await?;
        let row = paid(5, START + 600);
        self.cache.store(&row).await?;
        let current = self.cache.stored("suite|person", PRODUCT).await?;
        for seen in [None, before.as_ref(), current.as_ref()] {
            for held in [row.clone(), paid(5, START + 300)] {
                self.cache.store_after(seen, &held).await?;
                let stored = self.cache.retained(&row.subject, PRODUCT).await?;
                assert_eq!(stored.as_ref(), Some(&row), "{seen:?} then {held:?}");
            }
        }
        Ok(())
    }
}

macro_rules! in_both_caches {
    ($($name:ident),+ $(,)?) => {
        mod in_memory {
            use super::*;
            $(#[tokio::test]
            async fn $name() -> TestResult {
                World::new(InMemoryEntitlementCache::default(), InMemoryPlatformInbox::default())?
                    .$name()
                    .await
            })+
        }
        mod in_postgres {
            use super::*;
            $(#[tokio::test]
            #[ignore = "requires Docker PostgreSQL"]
            async fn $name() -> TestResult {
                let database = baukit_test::start_postgres().await?;
                let pool = PgPool::connect(database.connection_url()).await?;
                sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
                World::new(
                    PostgresEntitlementCache::without_accounts(pool.clone()),
                    PostgresPlatformInbox::new(pool),
                )?
                .$name()
                .await
            })+
        }
    };
}
in_both_caches!(
    a_held_summary_does_not_undo_a_suspension,
    an_event_leaves_an_expired_row_that_keeps_only_the_revision,
    a_hub_that_stays_behind_the_event_gives_no_grant,
    a_summary_replaces_a_contested_row,
    a_suspension_replaces_a_contested_row,
    a_held_repeat_does_not_shorten_a_paid_row,
);

/// The statements of the release before `require_revision` and `RowVersion`, for a product that goes
/// back to it or runs both during a deploy.
mod previous_release {
    pub const GET: &str = "SELECT revision FROM platform_entitlement_cache WHERE subject=$1 AND product_id=$2 AND valid_until>$3";
    pub const UPSERT: &str = "INSERT INTO platform_entitlement_cache(subject,product_id,tier,features,revision,valid_until,grace_until) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(subject,product_id) DO UPDATE SET tier=EXCLUDED.tier,features=EXCLUDED.features,revision=EXCLUDED.revision,valid_until=EXCLUDED.valid_until,grace_until=EXCLUDED.grace_until,updated_at=now() WHERE (platform_entitlement_cache.tier='free' AND platform_entitlement_cache.features='[]'::jsonb AND platform_entitlement_cache.revision=$8 AND platform_entitlement_cache.valid_until=$9 AND platform_entitlement_cache.grace_until IS NOT DISTINCT FROM $10) OR (NOT $11 AND (platform_entitlement_cache.revision < EXCLUDED.revision OR (platform_entitlement_cache.revision=EXCLUDED.revision AND platform_entitlement_cache.valid_until < EXCLUDED.valid_until)))";
}

struct PreviousRelease {
    pool: PgPool,
    subject: String,
    product_id: String,
}
impl PreviousRelease {
    async fn served(&self) -> TestResult<Option<i64>> {
        Ok(sqlx::query_scalar(previous_release::GET)
            .bind(&self.subject)
            .bind(&self.product_id)
            .bind(START)
            .fetch_optional(&self.pool)
            .await?)
    }
    async fn store_paid(&self, seen: Option<&EntitlementSnapshot>, revision: i64) -> TestResult {
        sqlx::query(previous_release::UPSERT)
            .bind(&self.subject)
            .bind(&self.product_id)
            .bind("business")
            .bind(sqlx::types::Json([FEATURE]))
            .bind(revision)
            .bind(START + ORGANIZATION_CACHE_TTL_SECONDS)
            .bind(None::<i64>)
            .bind(seen.map(|seen| i64::try_from(seen.revision)).transpose()?)
            .bind(seen.map(|seen| seen.valid_until))
            .bind(seen.and_then(|seen| seen.grace_until))
            .bind(false)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_previous_release_reads_the_new_rows_as_expired() -> TestResult {
    let database = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let cache = PostgresEntitlementCache::without_accounts(pool.clone());
    let organization = PreviousRelease {
        pool: pool.clone(),
        subject: organization_cache_subject(STUDIO),
        product_id: organization_cache_product(PRODUCT),
    };
    cache
        .require_revision(&organization.subject, &organization.product_id, 6)
        .await?;
    assert_eq!(organization.served().await?, None);
    organization.store_paid(None, 5).await?;
    assert_eq!(organization.served().await?, None);
    organization.store_paid(None, 6).await?;
    assert_eq!(organization.served().await?, Some(6));

    let person = PreviousRelease {
        pool,
        subject: "suite|person".into(),
        product_id: PRODUCT.into(),
    };
    let paid = EntitlementSnapshot {
        subject: person.subject.clone(),
        product_id: person.product_id.clone(),
        tier: "business".into(),
        features: vec![FEATURE.into()],
        revision: 6,
        valid_until: START + ORGANIZATION_CACHE_TTL_SECONDS,
        grace_until: None,
    };
    let free = EntitlementSnapshot {
        tier: "free".into(),
        features: Vec::new(),
        ..paid.clone()
    };
    cache.store_after(None, &paid).await?;
    cache.store_after(None, &free).await?;
    let contested = cache.stored(&person.subject, PRODUCT).await?;
    assert!(
        contested
            .as_ref()
            .is_some_and(|row| row.snapshot.valid_until < 0)
    );
    assert_eq!(person.served().await?, None);
    let seen = contested.as_ref().map(|row| &row.snapshot);
    person.store_paid(seen, 5).await?;
    assert_eq!(person.served().await?, Some(5));

    cache.store_after(contested.as_ref(), &paid).await?;
    cache.store_after(contested.as_ref(), &free).await?;
    assert_eq!(person.served().await?, None);
    Ok(())
}
