#![cfg(test)]
#![cfg(all(feature = "platform", feature = "postgres"))]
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

    async fn features(&self, replica: usize) -> Result<Vec<String>, PlanError> {
        Ok(self.replicas[replica]
            .organization_current(STUDIO)
            .await?
            .features)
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
        let _ = (&self.cache, self.features(0).await?);
        Ok(())
    }
}

#[tokio::test]
async fn a_held_summary_does_not_undo_a_suspension_in_memory() -> TestResult {
    World::new(
        InMemoryEntitlementCache::default(),
        InMemoryPlatformInbox::default(),
    )?
    .a_held_summary_does_not_undo_a_suspension()
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_held_summary_does_not_undo_a_suspension_in_postgres() -> TestResult {
    let database = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    World::new(
        PostgresEntitlementCache::new(pool.clone()),
        PostgresPlatformInbox::new(pool),
    )?
    .a_held_summary_does_not_undo_a_suspension()
    .await
}
