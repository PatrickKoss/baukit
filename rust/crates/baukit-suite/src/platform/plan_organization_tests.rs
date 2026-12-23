use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::from_second(self.0).expect("timestamp")
    }

    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

struct FakeGrants {
    summaries: Mutex<HashMap<Uuid, OrganizationSummary>>,
    memberships: Mutex<HashMap<String, Vec<SubjectOrganization>>>,
    summary_calls: AtomicUsize,
    membership_calls: AtomicUsize,
}

impl FakeGrants {
    fn new() -> Self {
        Self {
            summaries: Mutex::default(),
            memberships: Mutex::default(),
            summary_calls: AtomicUsize::new(0),
            membership_calls: AtomicUsize::new(0),
        }
    }

    fn set_summary(&self, key: Uuid, summary: OrganizationSummary) {
        self.summaries
            .lock()
            .expect("summaries")
            .insert(key, summary);
    }

    fn set_memberships(&self, subject: &str, orgs: Vec<SubjectOrganization>) {
        self.memberships
            .lock()
            .expect("memberships")
            .insert(subject.to_owned(), orgs);
    }
}

impl OrganizationDirectory for FakeGrants {
    async fn summary(
        &self,
        organization_id: Uuid,
    ) -> Result<OrganizationSummary, OrganizationError> {
        self.summary_calls.fetch_add(1, Ordering::SeqCst);
        self.summaries
            .lock()
            .expect("summaries")
            .get(&organization_id)
            .cloned()
            .ok_or(OrganizationError::NotFound)
    }
}

impl OrganizationGrants for FakeGrants {
    async fn subject_organizations(
        &self,
        suite_subject: &str,
        _cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        self.membership_calls.fetch_add(1, Ordering::SeqCst);
        let items = self
            .memberships
            .lock()
            .expect("memberships")
            .get(suite_subject)
            .cloned()
            .unwrap_or_default();
        Ok(SubjectOrganizationPage {
            items,
            next_cursor: None,
        })
    }
}

fn summary(org_id: Uuid, product_id: &str, tier: &str, revision: u64) -> OrganizationSummary {
    OrganizationSummary {
        organization_id: org_id,
        name: Some("Acme".to_owned()),
        status: OrganizationStatus::Active,
        product_id: product_id.to_owned(),
        tier: tier.to_owned(),
        features: vec!["pro".to_owned()],
        paid_quantity: Some(5),
        assigned_seats: 1,
        revision,
        sso_connection_active: false,
        directory_sync_active: false,
    }
}

#[test]
fn organization_cache_product_namespaces_by_product_id() {
    assert_eq!(organization_cache_product("hebkit"), "hebkit/organizations");
    assert_ne!(
        organization_cache_product("hebkit"),
        organization_cache_product("eigenruhe")
    );
}

#[test]
fn organization_role_satisfies_matches_role_hierarchy() {
    use OrganizationRole::{Admin, Billing, Member, Owner};
    let cases = [
        (Owner, Owner, true),
        (Owner, Admin, true),
        (Owner, Billing, true),
        (Owner, Member, true),
        (Admin, Owner, false),
        (Admin, Admin, true),
        (Admin, Billing, false),
        (Admin, Member, true),
        (Billing, Owner, false),
        (Billing, Admin, false),
        (Billing, Billing, true),
        (Billing, Member, false),
        (Member, Owner, false),
        (Member, Admin, false),
        (Member, Billing, false),
        (Member, Member, true),
    ];
    for (role, required, expected) in cases {
        assert_eq!(
            role.satisfies(required),
            expected,
            "{role:?}.satisfies({required:?})"
        );
    }
}

async fn primed_two_org_plans(
    org_a: Uuid,
    org_b: Uuid,
    subject: &str,
) -> (
    Arc<FakeGrants>,
    HubOrganizationPlans<FakeGrants, InMemoryEntitlementCache, FixedClock>,
) {
    let grants = Arc::new(FakeGrants::new());
    grants.set_summary(org_a, summary(org_a, "hebkit", "team", 1));
    grants.set_summary(org_b, summary(org_b, "hebkit", "business", 1));
    grants.set_memberships(
        subject,
        vec![
            SubjectOrganization {
                organization_id: org_a,
                account_role: OrganizationRole::Admin,
            },
            SubjectOrganization {
                organization_id: org_b,
                account_role: OrganizationRole::Member,
            },
        ],
    );
    let cache = Arc::new(InMemoryEntitlementCache::default());
    let plans = HubOrganizationPlans::new(
        "hebkit".to_owned(),
        Arc::clone(&grants),
        cache,
        Arc::new(FixedClock(1_000)),
    );
    assert_eq!(plans.current(org_a).await.expect("a").tier, "team");
    assert_eq!(plans.current(org_b).await.expect("b").tier, "business");
    assert_eq!(
        plans.membership(org_a, subject).await.expect("a member"),
        Some(OrganizationRole::Admin)
    );
    assert_eq!(
        plans.membership(org_b, subject).await.expect("b member"),
        Some(OrganizationRole::Member)
    );
    (grants, plans)
}

#[tokio::test]
async fn evict_organization_drops_only_that_org_cache_and_memberships() {
    let org_a = Uuid::from_u128(0x0a);
    let org_b = Uuid::from_u128(0x0b);
    let subject = "suite|alice";

    let (grants, plans) = primed_two_org_plans(org_a, org_b, subject).await;
    let summary_calls_before = grants.summary_calls.load(Ordering::SeqCst);
    let membership_calls_before = grants.membership_calls.load(Ordering::SeqCst);
    let epoch_before = plans.lock_members().epoch(&(org_a, subject.to_owned()));

    grants.set_summary(org_a, summary(org_a, "hebkit", "enterprise", 2));
    grants.set_memberships(
        subject,
        vec![SubjectOrganization {
            organization_id: org_b,
            account_role: OrganizationRole::Member,
        }],
    );

    plans.evict_organization(org_a, 2).await.expect("evict");

    assert_eq!(
        plans.store(
            (org_a, subject.to_owned()),
            epoch_before,
            OrganizationRole::Owner
        ),
        None
    );

    assert_eq!(
        plans.current(org_b).await.expect("b cached").tier,
        "business"
    );
    assert_eq!(
        grants.summary_calls.load(Ordering::SeqCst),
        summary_calls_before
    );
    assert_eq!(
        plans
            .membership(org_b, subject)
            .await
            .expect("b member cached"),
        Some(OrganizationRole::Member)
    );
    assert_eq!(
        grants.membership_calls.load(Ordering::SeqCst),
        membership_calls_before
    );

    assert_eq!(
        plans.current(org_a).await.expect("a refreshed").tier,
        "enterprise"
    );
    assert_eq!(
        grants.summary_calls.load(Ordering::SeqCst),
        summary_calls_before + 1
    );
    assert_eq!(
        plans.membership(org_a, subject).await.expect("a refreshed"),
        None
    );
    assert_eq!(
        grants.membership_calls.load(Ordering::SeqCst),
        membership_calls_before + 1
    );
}

#[tokio::test]
async fn refresh_rejects_mismatched_organization_id_or_product_id() {
    let org_a = Uuid::from_u128(0x1a);
    let org_b = Uuid::from_u128(0x1b);
    let grants = Arc::new(FakeGrants::new());
    let cache = Arc::new(InMemoryEntitlementCache::default());
    let plans = HubOrganizationPlans::new(
        "hebkit".to_owned(),
        Arc::clone(&grants),
        cache,
        Arc::new(FixedClock(1_000)),
    );

    grants.set_summary(org_a, summary(org_b, "hebkit", "team", 1));
    assert_eq!(
        plans.refresh(org_a).await,
        Err(PlanError::EntitlementsUnavailable)
    );

    grants.set_summary(org_a, summary(org_a, "other-product", "team", 1));
    assert_eq!(
        plans.refresh(org_a).await,
        Err(PlanError::EntitlementsUnavailable)
    );

    grants.set_summary(org_a, summary(org_a, "hebkit", "team", 1));
    assert_eq!(plans.refresh(org_a).await.expect("ok").tier, "team");
}

#[derive(Default)]
struct RecordingPlan {
    evicted_members: Mutex<Vec<(Uuid, String)>>,
    evicted_orgs: Mutex<Vec<(Uuid, u64)>>,
    fail_org_evict: AtomicBool,
}

impl AccountPlan for RecordingPlan {
    fn mode(&self) -> PlanMode {
        PlanMode::Hub
    }
    async fn refresh(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::EntitlementsUnavailable)
    }
    async fn current(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::EntitlementsUnavailable)
    }
    async fn credits(&self, _: &str) -> Result<CreditBalance, PlanError> {
        Err(PlanError::CreditsUnavailable)
    }
    async fn evict_member(&self, organization_id: Uuid, suite_subject: &str) {
        self.evicted_members
            .lock()
            .expect("members")
            .push((organization_id, suite_subject.to_owned()));
    }
    async fn evict_organization(
        &self,
        organization_id: Uuid,
        revision: u64,
    ) -> Result<(), PlanError> {
        self.evicted_orgs
            .lock()
            .expect("orgs")
            .push((organization_id, revision));
        if self.fail_org_evict.load(Ordering::SeqCst) {
            Err(PlanError::EntitlementsUnavailable)
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct PreparedRecording {
    event_id: String,
    now: jiff::Timestamp,
}

impl PlatformEventHandler for PreparedRecording {
    type Prepared = Unprepared;

    async fn handle(
        &self,
        _event: &PlatformEvent,
        _context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[derive(Default)]
struct RecordingHandler {
    handled: Mutex<Vec<String>>,
}

impl PlatformEventHandler for RecordingHandler {
    type Prepared = PreparedRecording;

    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        Ok(Some(PreparedRecording {
            event_id: event.envelope().event_id.clone(),
            now,
        }))
    }

    async fn handle(
        &self,
        event: &PlatformEvent,
        _context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.handled
            .lock()
            .expect("handled")
            .push(event.envelope().event_id.clone());
        Ok(())
    }
}

fn decode_event(
    event_id: &str,
    event_type: &str,
    user_id: &str,
    payload: &serde_json::Value,
    now: jiff::Timestamp,
) -> PlatformEvent {
    let decoder = PlatformEventDecoder::new("hub".to_owned(), None).expect("decoder");
    let body = serde_json::to_vec(&json!({
        "eventId": event_id,
        "type": event_type,
        "userId": user_id,
        "occurredAt": now.to_string(),
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": payload,
    }))
    .expect("json");
    decoder.decode(&body, now).expect("platform event")
}

#[tokio::test]
async fn membership_eviction_handler_evicts_on_seat_and_organization_events_and_forwards_prepare() {
    let org = Uuid::from_u128(0x99);
    let subject = "suite|alice";
    let now = jiff::Timestamp::from_second(1_700_000_000).expect("ts");

    let seat_event = decode_event(
        "evt-seat",
        "hub.seat.changed",
        subject,
        &json!({
            "organizationId": org,
            "product": "hebkit",
            "suiteSubject": subject,
            "assigned": false
        }),
        now,
    );
    let org_event = decode_event(
        "evt-org",
        "hub.organization.updated",
        &org.to_string(),
        &json!({
            "organizationId": org,
            "revision": 3
        }),
        now,
    );

    let plan = Arc::new(RecordingPlan::default());
    let next = Arc::new(RecordingHandler::default());
    let handler = MembershipEvictionHandler::new(Arc::clone(&plan), Arc::clone(&next));

    let prepared_seat = handler.prepare(&seat_event).await.expect("prepare seat");
    assert_eq!(
        prepared_seat.as_ref().map(|p| p.event_id.as_str()),
        Some("evt-seat")
    );
    assert_eq!(
        *plan.evicted_members.lock().expect("members"),
        vec![(org, subject.to_owned())]
    );

    let prepared_org = handler
        .prepare_at(&org_event, now)
        .await
        .expect("prepare_at org");
    assert_eq!(
        prepared_org,
        Some(PreparedRecording {
            event_id: "evt-org".to_owned(),
            now,
        })
    );
    assert_eq!(*plan.evicted_orgs.lock().expect("orgs"), vec![(org, 3)]);

    let mut context = EventContext::detached();
    handler
        .handle(&seat_event, &mut context)
        .await
        .expect("handle seat");
    handler
        .handle(&org_event, &mut context)
        .await
        .expect("handle org");
    assert_eq!(plan.evicted_members.lock().expect("members").len(), 2);
    assert_eq!(plan.evicted_orgs.lock().expect("orgs").len(), 2);
    assert_eq!(
        *next.handled.lock().expect("handled"),
        vec!["evt-seat".to_owned(), "evt-org".to_owned()]
    );

    plan.fail_org_evict.store(true, Ordering::SeqCst);
    assert_eq!(
        handler.prepare_at(&org_event, now).await,
        Err(PlatformError::Unavailable)
    );
}
