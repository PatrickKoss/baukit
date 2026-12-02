#![cfg(test)]
#![cfg(all(
    feature = "platform",
    feature = "postgres",
    feature = "trace-validation"
))]
//! MembershipCache traced across processes: a hub stand-in and two replicas.
//!
//! Each replica is a `HubAccountPlan` with its own `MembershipTrace`, and
//! receives hub events through `PlatformReceiver` with a `PostgresPlatformInbox`
//! in its own schema, so the eviction runs as it does in a product. The hub
//! stand-in holds the memberships, answers membership reads with its trace
//! clock, logs `Remove` and `ChangeRole` through `MembershipHubTrace`, and
//! sends each change to the replicas as a signed delivery with the clock in
//! `tracestate`. Every process writes its own file; the test merges them by
//! `(seq, clock, node)` the way `baukit models trace --collect` does.
//!
//! Three members run three scenarios in one trace: a removal that lands while
//! a hub read is in flight, a role change to Billing that one replica sees
//! before the other, and an eviction after the cache entry expired once. With
//! `BAUKIT_TRACE_DIR` set the merge goes to
//! `MembershipCache/membership_hub_trace-1.ndjson`, which `model-traces`
//! checks per member through `MembershipCacheTrace.project`. The trace is
//! written before the answers are compared, so a bug reverted into the code
//! fails the test and also leaves a trace for TLC to reject.

use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
    str::FromStr as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use baukit_config::Secret;
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;
use baukit_suite::platform::*;
use baukit_trace::{TRACE_DIR_ENV, tracestate_with_clock};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::{sync::Notify, task::JoinHandle};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type Answer = Result<Option<OrganizationRole>, PlanError>;

const TEST: &str = "membership_hub_trace";
const PRODUCT: &str = "bv";
const SOURCE: &str = "schluesselbund";
const SECRET: &str = "current";
const START: i64 = 1_800_000_000;
const STUDIO: Uuid = Uuid::from_u128(0x0a);
const ATELIER: Uuid = Uuid::from_u128(0x0b);
const ALICE: &str = "suite-test|alice";
const BOB: &str = "suite-test|bob";
const REPLICAS: [&str; 2] = ["r1", "r2"];

struct TestClock(AtomicI64);
impl PlatformClock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).unwrap_or(Timestamp::UNIX_EPOCH)
    }
}

/// The hub stand-in: memberships, its trace, and the replicas it delivers to.
struct Hub {
    roles: Mutex<HashMap<(Uuid, String), OrganizationRole>>,
    trace: MembershipHubTrace,
    events: AtomicU64,
}

impl Hub {
    fn role(&self, organization_id: Uuid, subject: &str) -> Option<OrganizationRole> {
        self.roles
            .lock()
            .ok()?
            .get(&(organization_id, subject.to_owned()))
            .copied()
    }

    fn set(&self, organization_id: Uuid, subject: &str, role: Option<OrganizationRole>) {
        if let Ok(mut roles) = self.roles.lock() {
            let key = (organization_id, subject.to_owned());
            match role {
                Some(role) => roles.insert(key, role),
                None => roles.remove(&key),
            };
        }
    }

    fn next_event_id(&self) -> String {
        format!("membership-{}", self.events.fetch_add(1, Ordering::SeqCst))
    }
}

/// One replica's connection to the hub. With `hold` set, a read captures the
/// hub's answer, signals `started`, and returns once `gate` opens.
struct HubLink {
    hub: Arc<Hub>,
    hold: AtomicBool,
    started: Notify,
    gate: Notify,
}

impl OrganizationDirectory for HubLink {
    async fn summary(&self, _: Uuid) -> Result<OrganizationSummary, OrganizationError> {
        Err(OrganizationError::NotFound)
    }
}

impl OrganizationGrants for HubLink {
    async fn subject_organizations(
        &self,
        subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, OrganizationError> {
        self.subject_organizations_traced(subject, cursor)
            .await
            .map(|(page, _)| page)
    }

    async fn subject_organizations_traced(
        &self,
        subject: &str,
        _: Option<&str>,
    ) -> Result<(SubjectOrganizationPage, Option<u64>), OrganizationError> {
        let items: Vec<SubjectOrganization> = [ATELIER, STUDIO]
            .into_iter()
            .filter_map(|organization_id| {
                self.hub
                    .role(organization_id, subject)
                    .map(|account_role| SubjectOrganization {
                        organization_id,
                        account_role,
                    })
            })
            .collect();
        let trace_clock = self.hub.trace.answered();
        if self.hold.load(Ordering::SeqCst) {
            self.started.notify_one();
            self.gate.notified().await;
        }
        let page = SubjectOrganizationPage {
            items,
            next_cursor: None,
        };
        Ok((page, trace_clock))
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

struct Replica<P> {
    plan: Arc<P>,
    link: Arc<HubLink>,
    trace: MembershipTrace,
    receiver: Router,
    read: Option<JoinHandle<Answer>>,
}

async fn schema_pool(url: &str, schema: &str) -> Result<PgPool, TestError> {
    let admin = PgPool::connect(url).await?;
    let create = match schema {
        "r1" => "CREATE SCHEMA r1",
        "r2" => "CREATE SCHEMA r2",
        other => return Err(format!("no schema for {other}").into()),
    };
    sqlx::raw_sql(create).execute(&admin).await?;
    admin.close().await;
    let options = PgConnectOptions::from_str(url)?.options([("search_path", schema)]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    Ok(pool)
}

fn replica(
    name: &str,
    hub: &Arc<Hub>,
    clock: &Arc<TestClock>,
    pool: PgPool,
    dir: &Path,
) -> Result<Replica<impl AccountPlan + 'static>, TestError> {
    let link = Arc::new(HubLink {
        hub: Arc::clone(hub),
        hold: AtomicBool::new(false),
        started: Notify::new(),
        gate: Notify::new(),
    });
    let trace = MembershipTrace::in_dir(dir, &format!("replica-{name}"), name)?;
    let verifier = TicketVerifier::with_source(
        "https://accounts.example.test".into(),
        PRODUCT.into(),
        Arc::new(NoKeys),
    )?;
    let plan = Arc::new(
        HubAccountPlan::new(
            PRODUCT.into(),
            VerifiedTicketSource::new(Arc::new(NoTickets), verifier),
            Arc::new(InMemoryEntitlementCache::default()),
            Arc::new(NoCredits),
            "https://accounts.example.test/plans",
        )?
        .with_organizations(Arc::clone(&link))
        .with_clock(Arc::clone(clock))
        .with_membership_trace(trace.clone()),
    );
    let handler = MembershipEvictionHandler::new(Arc::clone(&plan), Arc::new(Ignore))
        .with_trace(trace.clone());
    let receiver = PlatformReceiver::new(
        PlatformEventDecoder::new(SOURCE.into(), None)?,
        Secret::new(SECRET.into()),
        None,
        Arc::new(PostgresPlatformInbox::new(pool)),
        Arc::new(handler),
    )?
    .with_clock(Arc::clone(clock));
    Ok(Replica {
        plan,
        link,
        trace,
        receiver: router(receiver),
        read: None,
    })
}

/// The hub's delivery of a membership change, signed, with its trace clock.
fn delivery(
    event_id: &str,
    organization_id: Uuid,
    subject: &str,
    change: Change,
    timestamp: i64,
    clock: Option<u64>,
) -> Result<Request<Body>, TestError> {
    let (status, role) = match change {
        Change::Remove => ("removed", "member"),
        Change::ToBilling => ("active", "billing"),
    };
    let body = json!({
        "eventId": event_id,
        "type": format!("{SOURCE}.organization.membership_changed"),
        "userId": subject,
        "occurredAt": "2027-01-15T08:00:00Z",
        "sourceApp": SOURCE,
        "schemaVersion": 1,
        "payload": {
            "organizationId": organization_id,
            "suiteSubject": subject,
            "status": status,
            "accountRole": role
        }
    })
    .to_string();
    let mut request = Request::post("/platform/inbound")
        .header("content-type", "application/json")
        .header("x-suite-source", SOURCE)
        .header("x-suite-timestamp", timestamp.to_string())
        .header("x-suite-delivery-id", event_id)
        .header(
            "x-suite-signature",
            sign_webhook_hmac_sha256(SECRET.as_bytes(), timestamp, event_id, body.as_bytes()),
        );
    if let Some(clock) = clock {
        request = request.header("tracestate", tracestate_with_clock(Some("vendor=x"), clock));
    }
    Ok(request.body(Body::from(body))?)
}

#[derive(Clone, Copy)]
enum Change {
    Remove,
    ToBilling,
}

/// A change the hub made and has not delivered to every replica yet.
struct Pending {
    event_id: String,
    organization_id: Uuid,
    subject: &'static str,
    change: Change,
    clock: Option<u64>,
}

struct World<P> {
    hub: Arc<Hub>,
    clock: Arc<TestClock>,
    replicas: Vec<Replica<P>>,
    pending: Vec<Pending>,
    /// Answers that differed from the expected ones, checked after the trace is written.
    mismatches: Vec<String>,
}

impl<P: AccountPlan + 'static> World<P> {
    fn replica(&mut self, name: &str) -> Result<&mut Replica<P>, TestError> {
        let index = REPLICAS
            .iter()
            .position(|replica| *replica == name)
            .ok_or("unknown replica")?;
        self.replicas
            .get_mut(index)
            .ok_or_else(|| "no replica".into())
    }

    /// One model tick is half the cache TTL; no hub read may be in flight.
    fn tick(&self, ticks: i64) -> Result<(), TestError> {
        if self.replicas.iter().any(|replica| replica.read.is_some()) {
            return Err("the model does not tick during a hub read".into());
        }
        self.clock.0.fetch_add(
            ticks * (ORGANIZATION_CACHE_TTL_SECONDS / 2),
            Ordering::SeqCst,
        );
        Ok(())
    }

    fn expect(
        &mut self,
        what: &str,
        answer: Option<OrganizationRole>,
        expected: Option<OrganizationRole>,
    ) {
        if answer != expected {
            self.mismatches
                .push(format!("{what}: {answer:?}, expected {expected:?}"));
        }
    }

    /// A request that completes: a cached answer or a whole hub read.
    async fn request(
        &mut self,
        name: &str,
        organization_id: Uuid,
        subject: &str,
    ) -> Result<Option<OrganizationRole>, TestError> {
        let replica = self.replica(name)?;
        Ok(replica.plan.membership(organization_id, subject).await?)
    }

    /// Starts a request whose hub read stays in flight until `finish_read`.
    async fn start_read(
        &mut self,
        name: &str,
        organization_id: Uuid,
        subject: &'static str,
    ) -> Result<(), TestError> {
        let replica = self.replica(name)?;
        replica.link.hold.store(true, Ordering::SeqCst);
        let plan = Arc::clone(&replica.plan);
        let task = tokio::spawn(async move { plan.membership(organization_id, subject).await });
        replica.link.started.notified().await;
        replica.read = Some(task);
        Ok(())
    }

    async fn finish_read(&mut self, name: &str) -> Result<Option<OrganizationRole>, TestError> {
        let replica = self.replica(name)?;
        let task = replica.read.take().ok_or("no read in flight")?;
        replica.link.hold.store(false, Ordering::SeqCst);
        replica.link.gate.notify_one();
        Ok(task.await??)
    }

    async fn change(
        &mut self,
        organization_id: Uuid,
        subject: &'static str,
        change: Change,
    ) -> Result<(), TestError> {
        let clock = match change {
            Change::Remove => {
                self.hub.set(organization_id, subject, None);
                self.hub.trace.removed(organization_id, subject).await
            }
            Change::ToBilling => {
                self.hub
                    .set(organization_id, subject, Some(OrganizationRole::Billing));
                self.hub.trace.role_changed(organization_id, subject).await
            }
        };
        self.pending.push(Pending {
            event_id: self.hub.next_event_id(),
            organization_id,
            subject,
            change,
            clock,
        });
        Ok(())
    }

    /// Delivers the latest change to `name` through its receiver.
    async fn deliver(&mut self, name: &str) -> Result<(), TestError> {
        let timestamp = self.clock.now().as_second();
        let pending = self.pending.last().ok_or("nothing to deliver")?;
        let request = delivery(
            &pending.event_id,
            pending.organization_id,
            pending.subject,
            pending.change,
            timestamp,
            pending.clock,
        )?;
        let replica = self.replica(name)?;
        let response = replica.receiver.clone().oneshot(request).await?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(format!("delivery to {name} answered {}", response.status()).into());
        }
        Ok(())
    }

    /// A delivery the inbox already received changes nothing and logs nothing.
    async fn redeliver(&mut self, name: &str) -> Result<(), TestError> {
        self.deliver(name).await
    }
}

/// A read is in flight on r1 when the hub removes Alice and the event reaches
/// r1. The read finishes without caching her.
async fn remove_during_a_read<P: AccountPlan + 'static>(
    world: &mut World<P>,
) -> Result<(), TestError> {
    world.start_read("r1", STUDIO, ALICE).await?;
    world.change(STUDIO, ALICE, Change::Remove).await?;
    world.deliver("r1").await?;
    world.redeliver("r1").await?;
    let answer = world.finish_read("r1").await?;
    world.expect("finish_read(r1)", answer, None);
    world.deliver("r2").await?;
    let answer = world.request("r1", STUDIO, ALICE).await?;
    world.expect("request(r1, STUDIO, ALICE)", answer, None);
    Ok(())
}

/// Bob becomes Billing. r1 gets the event and reads Billing; r2 answers from
/// its cache until its own event arrives.
async fn role_change<P: AccountPlan + 'static>(world: &mut World<P>) -> Result<(), TestError> {
    let member = Some(OrganizationRole::Member);
    let billing = Some(OrganizationRole::Billing);
    let answer = world.request("r1", STUDIO, BOB).await?;
    world.expect("request(r1, STUDIO, BOB)", answer, member);
    let answer = world.request("r2", STUDIO, BOB).await?;
    world.expect("request(r2, STUDIO, BOB)", answer, member);
    world.change(STUDIO, BOB, Change::ToBilling).await?;
    world.deliver("r1").await?;
    let answer = world.request("r1", STUDIO, BOB).await?;
    world.expect("request(r1, STUDIO, BOB)", answer, billing);
    let answer = world.request("r2", STUDIO, BOB).await?;
    world.expect("request(r2, STUDIO, BOB)", answer, member);
    world.deliver("r2").await?;
    let answer = world.request("r2", STUDIO, BOB).await?;
    world.expect("request(r2, STUDIO, BOB)", answer, billing);
    let answer = world.request("r1", STUDIO, BOB).await?;
    world.expect("request(r1, STUDIO, BOB)", answer, billing);
    Ok(())
}

/// Alice in a second organization: cached, expired after the TTL, read
/// again, then evicted by her removal.
async fn eviction<P: AccountPlan + 'static>(world: &mut World<P>) -> Result<(), TestError> {
    let member = Some(OrganizationRole::Member);
    let answer = world.request("r1", ATELIER, ALICE).await?;
    world.expect("request(r1, ATELIER, ALICE)", answer, member);
    let answer = world.request("r1", ATELIER, ALICE).await?;
    world.expect("request(r1, ATELIER, ALICE)", answer, member);
    world.tick(2)?;
    let answer = world.request("r1", ATELIER, ALICE).await?;
    world.expect("request(r1, ATELIER, ALICE)", answer, member);
    world.change(ATELIER, ALICE, Change::Remove).await?;
    world.deliver("r1").await?;
    let answer = world.request("r1", ATELIER, ALICE).await?;
    world.expect("request(r1, ATELIER, ALICE)", answer, None);
    world.deliver("r2").await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn hub_and_replicas_produce_one_membership_trace() -> Result<(), TestError> {
    let container = baukit_test::start_postgres().await?;
    let processes = tempfile::tempdir()?;
    let clock = Arc::new(TestClock(AtomicI64::new(START)));
    let hub = Arc::new(Hub {
        roles: Mutex::new(HashMap::new()),
        trace: MembershipHubTrace::in_dir(processes.path(), "hub")?,
        events: AtomicU64::new(1),
    });
    for (organization_id, subject) in [(STUDIO, ALICE), (STUDIO, BOB), (ATELIER, ALICE)] {
        hub.set(organization_id, subject, Some(OrganizationRole::Member));
    }
    let mut replicas = Vec::new();
    for name in REPLICAS {
        let pool = schema_pool(container.connection_url(), name).await?;
        replicas.push(replica(name, &hub, &clock, pool, processes.path())?);
    }
    let mut world = World {
        hub: Arc::clone(&hub),
        clock,
        replicas,
        pending: Vec::new(),
        mismatches: Vec::new(),
    };
    remove_during_a_read(&mut world).await?;
    role_change(&mut world).await?;
    eviction(&mut world).await?;
    hub.trace.finish().await?;
    for replica in &world.replicas {
        replica.trace.finish().await?;
    }

    let lines = merged(processes.path())?;
    if let Some(dir) = std::env::var_os(TRACE_DIR_ENV).filter(|dir| !dir.is_empty()) {
        let out = PathBuf::from(dir).join("MembershipCache");
        std::fs::create_dir_all(&out)?;
        std::fs::write(out.join(format!("{TEST}-1.ndjson")), render(&lines))?;
    }
    assert!(world.mismatches.is_empty(), "{:#?}", world.mismatches);
    assert_remove_lands_inside_the_read(&lines)?;
    assert_deliveries_follow_their_change(&lines)?;
    assert_eq!(
        events_of(&lines, "DeliverEvent"),
        6,
        "one line per delivery"
    );
    assert_eq!(
        members_of(&lines),
        3,
        "one part per organization and subject"
    );
    drop(container);
    Ok(())
}

/// Every process's lines, ordered by `(seq, clock, node, file, line)`.
fn merged(dir: &Path) -> Result<Vec<Line>, TestError> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("MembershipCache"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    let mut keyed = Vec::new();
    for (file, path) in files.iter().enumerate() {
        for (number, text) in std::fs::read_to_string(path)?.lines().enumerate() {
            let line: Value = serde_json::from_str(text)?;
            let key = (
                line.get("seq").and_then(Value::as_u64).ok_or("no seq")?,
                line.get("clock")
                    .and_then(Value::as_u64)
                    .ok_or("no clock")?,
                line.get("node")
                    .and_then(Value::as_str)
                    .ok_or("no node")?
                    .to_owned(),
                file,
                number,
            );
            keyed.push((key, line, text.to_owned()));
        }
    }
    keyed.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(keyed
        .into_iter()
        .map(|(_, value, text)| Line { value, text })
        .collect())
}

/// A trace line as written, and parsed.
struct Line {
    value: Value,
    text: String,
}

fn event(line: &Line) -> Option<&str> {
    line.value.get("event").and_then(Value::as_str)
}

fn events_of(lines: &[Line], name: &str) -> usize {
    lines
        .iter()
        .filter(|line| event(line) == Some(name))
        .count()
}

fn members_of(lines: &[Line]) -> usize {
    let mut members: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.value.pointer("/args/member").and_then(Value::as_str))
        .collect();
    members.sort_unstable();
    members.dedup();
    members.len()
}

/// The merge puts the first `Remove` after r1's `StartRead` and before r1's
/// `DeliverEvent` and `FinishRead`, the order the hub saw them in.
fn assert_remove_lands_inside_the_read(lines: &[Line]) -> Result<(), TestError> {
    let position = |name: &str| {
        lines
            .iter()
            .position(|line| event(line) == Some(name))
            .ok_or(format!("no {name}"))
    };
    let (start, remove, deliver, finish) = (
        position("StartRead")?,
        position("Remove")?,
        position("DeliverEvent")?,
        position("FinishRead")?,
    );
    assert!(
        start < remove && remove < deliver && deliver < finish,
        "StartRead {start}, Remove {remove}, DeliverEvent {deliver}, FinishRead {finish}"
    );
    Ok(())
}

/// Every `DeliverEvent` sorts after the hub change it delivers. The replica
/// learns the change's clock only from the delivery's `tracestate`, so this
/// fails when the receiver does not pass the clock on.
fn assert_deliveries_follow_their_change(lines: &[Line]) -> Result<(), TestError> {
    let member = |line: &Line| {
        line.value
            .pointer("/args/member")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let mut changed: HashMap<String, usize> = HashMap::new();
    for (index, line) in lines.iter().enumerate() {
        let key = member(line).ok_or("a line without args.member")?;
        match event(line) {
            Some("Remove" | "ChangeRole") => {
                changed.insert(key, index);
            }
            Some("DeliverEvent") if !changed.contains_key(&key) => {
                return Err(format!("line {}: delivery before any change", index + 1).into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn render(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|line| format!("{}\n", line.text))
        .collect()
}
