//! Two hundred people get a seat in one organization, at a hub that allows 60 calls a minute.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use baukit_jobs::{JobWakeup, WorkerConfig, WorkerRunner, spawn_enqueue_listener};
use baukit_ratelimit::{Quota, RateLimitDecision, RateLimitStore, RateLimitStoreError};
use baukit_runtime::ShutdownToken;
use baukit_suite::platform::{
    EventWriteGuard, HubError, OrganizationMemberPage, OrganizationRole, SubjectOrganizationPage,
    member_copy::{FakeDirectory, MemberCopy, MemberCopySettings, MemberDirectory, MemberJobs},
};
use tokio::{task::JoinSet, time::sleep};
use uuid::Uuid;

use super::world::{ACME, Accounts, ProductRows, TestResult, World, deliver, membership, seat};

const PEOPLE: usize = 200;
/// The clock of both call budgets runs this much faster than the real one.
const SPEED: u32 = 20;
const HUB_CALLS_PER_MINUTE: f64 = 60.0;
const HUB_BURST: f64 = 10.0;
const PAGE_SIZE: usize = 50;
/// The hub delivers this many events at a time.
const DELIVERIES: usize = 5;
const CREDIT_CALL_EVERY: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_mins(20);

/// A token bucket on the fast clock.
#[derive(Clone)]
struct Bucket(Arc<Mutex<(f64, Instant)>>);

impl Bucket {
    fn full(capacity: f64) -> Self {
        Self(Arc::new(Mutex::new((capacity, Instant::now()))))
    }

    fn take(&self, per_minute: f64, capacity: f64) -> Result<(), Duration> {
        let mut state = self.0.lock().unwrap();
        let refilled = state.1.elapsed().as_secs_f64() * f64::from(SPEED) * per_minute / 60.0;
        let tokens = (state.0 + refilled).min(capacity);
        *state = (tokens, Instant::now());
        if tokens < 1.0 {
            let wait = (1.0 - tokens) * 60.0 / per_minute / f64::from(SPEED);
            return Err(Duration::from_secs_f64(wait));
        }
        state.0 -= 1.0;
        Ok(())
    }
}

struct FastBudget(Bucket);

impl RateLimitStore for FastBudget {
    async fn check_and_consume(
        &self,
        _: &str,
        quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        let capacity = f64::from(u32::try_from(quota.capacity()).unwrap());
        let taken = self.0.take(capacity, capacity);
        Ok(RateLimitDecision {
            allowed: taken.is_ok(),
            remaining: 0,
            retry_after: taken.err().unwrap_or_default(),
        })
    }
}

struct LimitedHub {
    members: FakeDirectory,
    allowance: Bucket,
}

impl LimitedHub {
    fn call(&self) -> Result<(), HubError> {
        call_hub(&self.allowance)
    }
}

fn call_hub(allowance: &Bucket) -> Result<(), HubError> {
    allowance
        .take(HUB_CALLS_PER_MINUTE, HUB_CALLS_PER_MINUTE + HUB_BURST)
        .map_err(|_| HubError::Unavailable)
}

impl MemberDirectory for LimitedHub {
    async fn members(
        &self,
        organization: Uuid,
        cursor: Option<&str>,
    ) -> Result<OrganizationMemberPage, HubError> {
        self.call()?;
        self.members.members(organization, cursor).await
    }

    async fn organizations_for_subject(
        &self,
        subject: &str,
        cursor: Option<&str>,
    ) -> Result<SubjectOrganizationPage, HubError> {
        self.call()?;
        self.members
            .organizations_for_subject(subject, cursor)
            .await
    }
}

#[derive(Default)]
struct CreditCalls {
    made: AtomicUsize,
    refused: AtomicUsize,
}

impl CreditCalls {
    /// Spends credits like the rest of the product until the test aborts it.
    async fn run(self: Arc<Self>, allowance: Bucket) {
        loop {
            self.made.fetch_add(1, Ordering::SeqCst);
            if call_hub(&allowance).is_err() {
                self.refused.fetch_add(1, Ordering::SeqCst);
            }
            sleep(CREDIT_CALL_EVERY / SPEED).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires Docker PostgreSQL"]
async fn a_large_change_needs_few_calls_and_leaves_room_for_credits() -> TestResult {
    let world = World::new().await?;
    let members = FakeDirectory::new(PAGE_SIZE);
    let allowance = Bucket::full(HUB_CALLS_PER_MINUTE + HUB_BURST);
    let budget = MemberCopySettings::default().calls_per_minute;
    let copy = Arc::new(MemberCopy::new(
        world.store.clone(),
        EventWriteGuard::new(world.erasures.clone(), Accounts),
        LimitedHub {
            members: members.clone(),
            allowance: allowance.clone(),
        },
        ProductRows,
        FastBudget(Bucket::full(f64::from(u32::try_from(budget)?))),
        MemberCopySettings::default(),
    ));
    let shutdown = ShutdownToken::new(Duration::from_secs(10));
    let wakeup = JobWakeup::new();
    let listener = spawn_enqueue_listener(world.pool.clone(), wakeup.clone(), shutdown.clone());
    let jobs = MemberJobs::new(Arc::clone(&copy));
    let runner = WorkerRunner::new(
        Arc::new(world.store.clone()),
        Arc::new(jobs),
        WorkerConfig::default(),
    )?
    .with_wakeup(wakeup);
    let runner = tokio::spawn(runner.run(shutdown.clone()));
    let credits = Arc::new(CreditCalls::default());
    let spending = tokio::spawn(Arc::clone(&credits).run(allowance));

    let started = Instant::now();
    let mut deliveries = JoinSet::new();
    for number in 0..PEOPLE {
        let person = format!("suite-test|{number}");
        members.allow(ACME, &person, OrganizationRole::Member).await;
        let (pool, copy) = (world.pool.clone(), Arc::clone(&copy));
        deliveries.spawn(async move {
            for (kind, payload) in [
                ("organization.membership_changed", membership(ACME, &person)),
                ("seat.changed", seat(ACME, &person)),
            ] {
                deliver(&pool, &copy, kind, &person, payload)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok::<_, String>(())
        });
        if deliveries.len() == DELIVERIES {
            deliveries.join_next().await.ok_or("no delivery")???;
        }
    }
    while let Some(delivered) = deliveries.join_next().await {
        delivered??;
    }
    while world.open_requests().await? > 0 || world.members(ACME).await?.len() < PEOPLE {
        assert!(
            started.elapsed() < PATIENCE / SPEED,
            "the copy never catches up"
        );
        sleep(Duration::from_millis(5)).await;
    }
    let waited = started.elapsed() * SPEED;
    let calls = members.calls();
    spending.abort();
    shutdown.trigger();
    runner.await??;
    listener.await?;

    assert!(calls <= PEOPLE / 2, "{calls} calls for 400 events");
    assert!(
        waited < Duration::from_mins(10),
        "the last person waited {waited:?}"
    );
    assert!(credits.made.load(Ordering::SeqCst) > 0);
    assert_eq!(credits.refused.load(Ordering::SeqCst), 0);
    println!("{calls} calls, the last person waited {waited:?}");
    Ok(())
}
