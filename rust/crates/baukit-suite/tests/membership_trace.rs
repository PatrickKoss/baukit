#![cfg(test)]
#![cfg(all(feature = "platform", feature = "trace-validation"))]
//! The MembershipCache trace test.
//!
//! Two replicas, each a `HubAccountPlan` with its own membership cache, share
//! one hub and one clock. The machine takes only the steps
//! `models/MembershipCache` has: a clock tick of half the cache TTL, the hub
//! removing Alice or changing her role from Member to Billing, delivering the
//! membership event to one replica through `MembershipEvictionHandler`, and a
//! `membership` request that either answers from the cache or reads the hub.
//! The hub also suspends and resumes the organization, sends its events in any
//! order, and both replicas read the summary through one shared cache.
//! A hub read waits on a gate, so other steps run while it is in flight. With
//! `BAUKIT_TRACE_DIR` set, every seed writes
//! `MembershipCache/membership_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `MembershipCacheTrace.tla`.
use baukit_core::clock::Clock;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI64, AtomicU32, Ordering},
};

use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::Timestamp;
use tokio::{sync::Notify, task::JoinHandle};
use uuid::Uuid;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type Summary = Result<OrganizationEntitlement, PlanError>;
type Answer = Result<Option<OrganizationRole>, PlanError>;

const MODEL: &str = "MembershipCache";
const PRODUCT: &str = "bv";
const FEATURE: &str = "bv.privacy";
const ALICE: &str = "suite-test|alice";
const STUDIO: Uuid = Uuid::from_u128(0x0a);
const START: i64 = 1_800_000_000;
const REPLICAS: [&str; 2] = ["r1", "r2"];
/// One model tick; `TTL = 2` in `MembershipCacheTrace.cfg`.
const TICK_SECONDS: i64 = ORGANIZATION_CACHE_TTL_SECONDS / 2;
const SEEDS: u64 = 12;
const STEPS: usize = 40;

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).expect("in range")
    }
    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

const FIRST_REVISION: u32 = 1;

/// The hub suspends the organization at every even revision.
fn organization_summary(revision: u32) -> OrganizationSummary {
    OrganizationSummary {
        organization_id: STUDIO,
        name: None,
        status: if revision.is_multiple_of(2) {
            OrganizationStatus::Suspended
        } else {
            OrganizationStatus::Active
        },
        product_id: PRODUCT.into(),
        tier: "business".into(),
        features: vec![FEATURE.into()],
        paid_quantity: None,
        assigned_seats: 1,
        revision: revision.into(),
        sso_connection_active: false,
        directory_sync_active: false,
    }
}

/// One replica's view of the hub. A read takes the hub's answer when it
/// starts, signals `started`, and returns once `gate` opens.
struct GatedHub {
    hub: Arc<Mutex<Option<OrganizationRole>>>,
    seen: Mutex<Option<OrganizationRole>>,
    started: Notify,
    gate: Notify,
    organization: Arc<AtomicU32>,
    summary_started: Notify,
    summary_gate: Notify,
}
impl OrganizationDirectory for GatedHub {
    async fn summary(&self, _: Uuid) -> Result<OrganizationSummary, OrganizationError> {
        let answer = organization_summary(self.organization.load(Ordering::SeqCst));
        self.summary_started.notify_one();
        self.summary_gate.notified().await;
        Ok(answer)
    }
}
impl OrganizationGrants for GatedHub {
    async fn subject_organizations(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        let role = *self.hub.lock().expect("hub");
        *self.seen.lock().expect("seen") = role;
        self.started.notify_one();
        self.gate.notified().await;
        Ok(SubjectOrganizationPage {
            items: role
                .map(|account_role| SubjectOrganization {
                    organization_id: STUDIO,
                    account_role,
                })
                .into_iter()
                .collect(),
            next_cursor: None,
        })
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

fn plan(
    hub: Arc<GatedHub>,
    cache: Arc<InMemoryEntitlementCache>,
    clock: Arc<TestClock>,
) -> impl AccountPlan {
    let verifier = TicketVerifier::with_source(
        "https://accounts.example.test".into(),
        PRODUCT.into(),
        Arc::new(NoKeys),
    )
    .expect("verifier");
    HubAccountPlan::new(
        PRODUCT.into(),
        VerifiedTicketSource::new(Arc::new(NoTickets), verifier),
        cache,
        Arc::new(NoCredits),
        "https://accounts.example.test/plans",
    )
    .expect("plan")
    .with_organizations(hub)
    .with_clock(clock)
}

fn membership_changed(status: &str, role: &str) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": format!("membership-{status}-{role}"),
        "type": "schluesselbund.organization.membership_changed",
        "userId": ALICE,
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": "schluesselbund",
        "schemaVersion": 1,
        "payload": {
            "organizationId": STUDIO,
            "suiteSubject": ALICE,
            "status": status,
            "accountRole": role
        }
    });
    Ok(PlatformEventDecoder::new("schluesselbund".into(), None)?
        .decode(&serde_json::to_vec(&body)?, "2027-01-15T08:00:00Z".parse()?)?)
}

fn organization_updated(revision: u32) -> Result<PlatformEvent, TestError> {
    let body = serde_json::json!({
        "eventId": format!("organization-{revision}"),
        "type": "hub.organization.updated",
        "userId": STUDIO,
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": { "organizationId": STUDIO, "revision": revision }
    });
    Ok(PlatformEventDecoder::new("hub".into(), None)?
        .decode(&serde_json::to_vec(&body)?, "2027-01-15T08:00:00Z".parse()?)?)
}

fn model_role(role: OrganizationRole) -> Result<&'static str, TestError> {
    match role {
        OrganizationRole::Member => Ok("member"),
        OrganizationRole::Billing => Ok("billing"),
        other => Err(format!("{other:?} is not a role the model has").into()),
    }
}

/// The revision a caller got, 0 for none. A suspended organization has no feature.
fn answered(answer: Summary) -> Result<u32, TestError> {
    match answer {
        Ok(grant) => {
            assert_eq!(
                grant.features.is_empty(),
                grant.revision.is_multiple_of(2),
                "{grant:?}"
            );
            Ok(grant.revision.try_into()?)
        }
        Err(PlanError::EntitlementsUnavailable) => Ok(0),
        Err(error) => Err(error.into()),
    }
}

fn model_answer(answer: Option<OrganizationRole>) -> Result<&'static str, TestError> {
    answer.map_or(Ok("none"), model_role)
}

/// P-15: `models/trace-check.sh` accepts every trace of two replicas caching one membership.
/// Guards: baukit_suite::platform::plan_organization::HubOrganizationPlans::store
/// Mutant: crates/baukit-suite/src/platform/plan_organization.rs: `members.epoch(&key) != started` -> `false`
#[tokio::test]
async fn membership_cache_trace_matches_the_hub() -> Result<(), TestError> {
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("membership_trace", seed)?);
        Machine::new(seed, &sink).run().await?;
        sink.finish().await?;
    }
    Ok(())
}

/// The hub suspends the organization while its older answer travels to the first replica, and the
/// event reaches the second one.
#[tokio::test]
async fn a_held_summary_does_not_undo_a_suspension() -> Result<(), TestError> {
    let sink = SelectedTraceSink::from_env(TraceRun::new("membership_held_summary", 1)?);
    let mut machine = Machine::new(1, &sink);
    machine.summary_step(0).await?;
    machine.change_organization().await;
    machine.deliver_revision(1, 2).await?;
    machine.finish_summary(0).await?;
    machine.finish_summary(0).await?;
    machine.summary_step(1).await?;
    let stored = machine.stored_summary().await?;
    sink.finish().await?;
    assert_eq!(stored, 2);
    Ok(())
}

struct Replica<P> {
    plan: Arc<P>,
    hub: Arc<GatedHub>,
    read: Option<JoinHandle<Answer>>,
    undelivered: bool,
    summary: Option<JoinHandle<Summary>>,
}

struct Machine<'a, P> {
    sink: &'a SelectedTraceSink,
    random: Random,
    clock: Arc<TestClock>,
    hub: Arc<Mutex<Option<OrganizationRole>>>,
    replicas: Vec<Replica<P>>,
    ticks: i64,
    event: Option<PlatformEvent>,
    cache: Arc<InMemoryEntitlementCache>,
    organization: Arc<AtomicU32>,
}

impl<'a> Machine<'a, ()> {
    fn new(seed: u64, sink: &'a SelectedTraceSink) -> Machine<'a, impl AccountPlan + 'static> {
        let clock = Arc::new(TestClock(AtomicI64::new(START)));
        let hub = Arc::new(Mutex::new(Some(OrganizationRole::Member)));
        let cache = Arc::new(InMemoryEntitlementCache::default());
        let organization = Arc::new(AtomicU32::new(FIRST_REVISION));
        let replicas = REPLICAS
            .iter()
            .map(|_| {
                let gated = Arc::new(GatedHub {
                    hub: Arc::clone(&hub),
                    seen: Mutex::new(None),
                    started: Notify::new(),
                    gate: Notify::new(),
                    organization: Arc::clone(&organization),
                    summary_started: Notify::new(),
                    summary_gate: Notify::new(),
                });
                Replica {
                    plan: Arc::new(plan(
                        Arc::clone(&gated),
                        Arc::clone(&cache),
                        Arc::clone(&clock),
                    )),
                    hub: gated,
                    read: None,
                    undelivered: false,
                    summary: None,
                }
            })
            .collect();
        Machine {
            sink,
            random: Random(seed),
            clock,
            hub,
            replicas,
            ticks: 0,
            event: None,
            cache,
            organization,
        }
    }
}

impl<P: AccountPlan + 'static> Machine<'_, P> {
    async fn run(mut self) -> Result<(), TestError> {
        for _ in 0..STEPS {
            let replica = self.random.below(REPLICAS.len());
            match self.random.below(16) {
                0 | 1 => self.tick().await,
                2 => self.remove().await?,
                3 => self.change_role().await?,
                4 | 5 => self.deliver(replica).await?,
                10 => self.change_organization().await,
                11 | 12 => self.deliver_organization(replica).await?,
                13..=15 => self.summary_step(replica).await?,
                _ => self.request_step(replica).await?,
            }
        }
        for replica in 0..REPLICAS.len() {
            self.finish_read(replica).await?;
            while self.replicas[replica].summary.is_some() {
                self.finish_summary(replica).await?;
            }
        }
        Ok(())
    }

    async fn change_organization(&mut self) {
        let rev = self.organization.fetch_add(1, Ordering::SeqCst) + 1;
        trace_event!(self.sink, model: MODEL, node: "hub", event: "ChangeOrganization",
            args: {}, state: { rev: rev });
    }

    async fn stored_summary(&self) -> Result<u32, TestError> {
        Ok(self
            .cache
            .revision(
                &organization_cache_subject(STUDIO),
                &organization_cache_product(PRODUCT),
            )
            .await?
            .try_into()?)
    }

    /// Delivers any revision so far, so events repeat and arrive out of order.
    async fn deliver_organization(&mut self, index: usize) -> Result<(), TestError> {
        let newest = usize::try_from(self.organization.load(Ordering::SeqCst))?;
        let revision = u32::try_from(self.random.below(newest))? + 1;
        self.deliver_revision(index, revision).await
    }

    async fn deliver_revision(&self, index: usize, revision: u32) -> Result<(), TestError> {
        let plan = Arc::clone(&self.replicas[index].plan);
        MembershipEvictionHandler::new(plan, Arc::new(Ignore))
            .handle(
                &organization_updated(revision)?,
                &mut EventContext::detached(),
            )
            .await?;
        let name = REPLICAS[index];
        let row = self.stored_summary().await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "DeliverOrganization",
            args: { replica: name, rev: revision }, state: { row: row });
        Ok(())
    }

    async fn summary_step(&mut self, index: usize) -> Result<(), TestError> {
        if self.replicas[index].summary.is_some() {
            return self.finish_summary(index).await;
        }
        let name = REPLICAS[index];
        let replica = &mut self.replicas[index];
        let plan = Arc::clone(&replica.plan);
        let mut task = tokio::spawn(async move { plan.organization_current(STUDIO).await });
        tokio::select! {
            biased;
            answer = &mut task => {
                let rev = answered(answer?)?;
                trace_event!(self.sink, model: MODEL, node: name, event: "CachedSummary",
                    args: { replica: name }, state: { rev: rev });
            }
            () = replica.hub.summary_started.notified() => {
                replica.summary = Some(task);
                self.started_summary(index).await;
            }
        }
        Ok(())
    }

    async fn started_summary(&self, index: usize) {
        let name = REPLICAS[index];
        let rev = self.organization.load(Ordering::SeqCst);
        trace_event!(self.sink, model: MODEL, node: name, event: "StartSummary",
            args: { replica: name }, state: { rev: rev });
    }

    /// Lets the hub's answer through. A replica that finds a newer revision in the cache asks the
    /// hub once more before it gives up.
    async fn finish_summary(&mut self, index: usize) -> Result<(), TestError> {
        let name = REPLICAS[index];
        let replica = &mut self.replicas[index];
        let Some(mut task) = replica.summary.take() else {
            return Ok(());
        };
        replica.hub.summary_gate.notify_one();
        let (rev, asks_again) = tokio::select! {
            biased;
            answer = &mut task => (answered(answer?)?, false),
            () = replica.hub.summary_started.notified() => {
                replica.summary = Some(task);
                (0, true)
            }
        };
        let row = self.stored_summary().await?;
        trace_event!(self.sink, model: MODEL, node: name, event: "FinishSummary",
            args: { replica: name }, state: { rev: rev, row: row });
        if asks_again {
            self.started_summary(index).await;
        }
        Ok(())
    }

    fn hub_role(&self) -> Option<OrganizationRole> {
        *self.hub.lock().expect("hub")
    }

    /// The model's clock does not move while a hub read is in flight.
    async fn tick(&mut self) {
        if self.replicas.iter().any(|replica| replica.read.is_some()) {
            return;
        }
        self.clock.0.fetch_add(TICK_SECONDS, Ordering::SeqCst);
        self.ticks += 1;
        let now = self.ticks;
        trace_event!(self.sink, model: MODEL, node: "clock", event: "Tick",
            args: {}, state: { now: now });
    }

    async fn remove(&mut self) -> Result<(), TestError> {
        if self.hub_role().is_none() {
            return Ok(());
        }
        *self.hub.lock().expect("hub") = None;
        self.emit(membership_changed("removed", "member")?);
        trace_event!(self.sink, model: MODEL, node: "hub", event: "Remove",
            args: {}, state: {});
        Ok(())
    }

    async fn change_role(&mut self) -> Result<(), TestError> {
        if self.hub_role() != Some(OrganizationRole::Member) {
            return Ok(());
        }
        *self.hub.lock().expect("hub") = Some(OrganizationRole::Billing);
        self.emit(membership_changed("active", "billing")?);
        trace_event!(self.sink, model: MODEL, node: "hub", event: "ChangeRole",
            args: {}, state: {});
        Ok(())
    }

    fn emit(&mut self, event: PlatformEvent) {
        self.event = Some(event);
        for replica in &mut self.replicas {
            replica.undelivered = true;
        }
    }

    async fn deliver(&mut self, index: usize) -> Result<(), TestError> {
        let replica = &mut self.replicas[index];
        let Some(event) = self.event.as_ref().filter(|_| replica.undelivered) else {
            return Ok(());
        };
        MembershipEvictionHandler::new(Arc::clone(&replica.plan), Arc::new(Ignore))
            .handle(event, &mut EventContext::detached())
            .await?;
        replica.undelivered = false;
        let name = REPLICAS[index];
        trace_event!(self.sink, model: MODEL, node: name, event: "DeliverEvent",
            args: { replica: name }, state: {});
        Ok(())
    }

    /// Finishes the replica's hub read if one is in flight, otherwise starts a
    /// request.
    async fn request_step(&mut self, index: usize) -> Result<(), TestError> {
        if self.replicas[index].read.is_some() {
            return self.finish_read(index).await;
        }
        self.request(index).await
    }

    async fn request(&mut self, index: usize) -> Result<(), TestError> {
        let name = REPLICAS[index];
        let replica = &mut self.replicas[index];
        let plan = Arc::clone(&replica.plan);
        let mut task = tokio::spawn(async move { plan.membership(STUDIO, ALICE).await });
        tokio::select! {
            biased;
            answer = &mut task => {
                let role = model_answer(answer??)?;
                trace_event!(self.sink, model: MODEL, node: name, event: "CachedRequest",
                    args: { replica: name }, state: { role: role });
            }
            () = replica.hub.started.notified() => {
                replica.read = Some(task);
                let seen = *replica.hub.seen.lock().expect("seen");
                match seen {
                    Some(role) => {
                        let role = model_role(role)?;
                        trace_event!(self.sink, model: MODEL, node: name, event: "StartRead",
                            args: { replica: name }, state: { member: true, role: role });
                    }
                    None => {
                        trace_event!(self.sink, model: MODEL, node: name, event: "StartRead",
                            args: { replica: name }, state: { member: false });
                    }
                }
            }
        }
        Ok(())
    }

    async fn finish_read(&mut self, index: usize) -> Result<(), TestError> {
        let replica = &mut self.replicas[index];
        let Some(task) = replica.read.take() else {
            return Ok(());
        };
        replica.hub.gate.notify_one();
        let role = model_answer(task.await??)?;
        let name = REPLICAS[index];
        trace_event!(self.sink, model: MODEL, node: name, event: "FinishRead",
            args: { replica: name }, state: { role: role });
        Ok(())
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}
