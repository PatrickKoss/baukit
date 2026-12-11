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
//! A hub read waits on a gate, so other steps run while it is in flight. With
//! `BAUKIT_TRACE_DIR` set, every seed writes
//! `MembershipCache/membership_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `MembershipCacheTrace.tla`.
use baukit_core::clock::Clock;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI64, Ordering},
};

use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::Timestamp;
use tokio::{sync::Notify, task::JoinHandle};
use uuid::Uuid;

type TestError = Box<dyn std::error::Error + Send + Sync>;
type Answer = Result<Option<OrganizationRole>, PlanError>;

const MODEL: &str = "MembershipCache";
const PRODUCT: &str = "bv";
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

/// One replica's view of the hub. A read takes the hub's answer when it
/// starts, signals `started`, and returns once `gate` opens.
struct GatedHub {
    hub: Arc<Mutex<Option<OrganizationRole>>>,
    seen: Mutex<Option<OrganizationRole>>,
    started: Notify,
    gate: Notify,
}
impl OrganizationDirectory for GatedHub {
    async fn summary(&self, _: Uuid) -> Result<OrganizationSummary, OrganizationError> {
        Err(OrganizationError::NotFound)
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

fn plan(hub: Arc<GatedHub>, clock: Arc<TestClock>) -> impl AccountPlan {
    let verifier = TicketVerifier::with_source(
        "https://accounts.example.test".into(),
        PRODUCT.into(),
        Arc::new(NoKeys),
    )
    .expect("verifier");
    HubAccountPlan::new(
        PRODUCT.into(),
        VerifiedTicketSource::new(Arc::new(NoTickets), verifier),
        Arc::new(InMemoryEntitlementCache::default()),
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

fn model_role(role: OrganizationRole) -> Result<&'static str, TestError> {
    match role {
        OrganizationRole::Member => Ok("member"),
        OrganizationRole::Billing => Ok("billing"),
        other => Err(format!("{other:?} is not a role the model has").into()),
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

struct Replica<P> {
    plan: Arc<P>,
    hub: Arc<GatedHub>,
    read: Option<JoinHandle<Answer>>,
    undelivered: bool,
}

struct Machine<'a, P> {
    sink: &'a SelectedTraceSink,
    random: Random,
    clock: Arc<TestClock>,
    hub: Arc<Mutex<Option<OrganizationRole>>>,
    replicas: Vec<Replica<P>>,
    ticks: i64,
    event: Option<PlatformEvent>,
}

impl<'a> Machine<'a, ()> {
    fn new(seed: u64, sink: &'a SelectedTraceSink) -> Machine<'a, impl AccountPlan + 'static> {
        let clock = Arc::new(TestClock(AtomicI64::new(START)));
        let hub = Arc::new(Mutex::new(Some(OrganizationRole::Member)));
        let replicas = REPLICAS
            .iter()
            .map(|_| {
                let gated = Arc::new(GatedHub {
                    hub: Arc::clone(&hub),
                    seen: Mutex::new(None),
                    started: Notify::new(),
                    gate: Notify::new(),
                });
                Replica {
                    plan: Arc::new(plan(Arc::clone(&gated), Arc::clone(&clock))),
                    hub: gated,
                    read: None,
                    undelivered: false,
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
        }
    }
}

impl<P: AccountPlan + 'static> Machine<'_, P> {
    async fn run(mut self) -> Result<(), TestError> {
        for _ in 0..STEPS {
            let replica = self.random.below(REPLICAS.len());
            match self.random.below(10) {
                0 | 1 => self.tick().await,
                2 => self.remove().await?,
                3 => self.change_role().await?,
                4 | 5 => self.deliver(replica).await?,
                _ => self.request_step(replica).await?,
            }
        }
        for replica in 0..REPLICAS.len() {
            self.finish_read(replica).await?;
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
