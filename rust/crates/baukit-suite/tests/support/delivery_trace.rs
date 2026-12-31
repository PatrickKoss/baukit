//! The SuiteDelivery trace test.
//!
//! Up to three deliveries of one link run at once, each on the real delivery service and store. A
//! seeded driver lets one of them go on at a time. An attempt stops before it claims a probe, because
//! its own connection pool asks the driver before it hands out a connection again, and it stops at the
//! peer, whose answer the driver chooses. After each step the driver reads the link row. With
//! `BAUKIT_TRACE_DIR` set, every seed writes `SuiteDelivery/delivery_trace-<seed>.ndjson`, which
//! `models/trace-check.sh` checks against `SuiteDeliveryTrace.tla`.
use std::{collections::BTreeSet, time::Duration};

use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use sqlx::postgres::PgPoolOptions;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::*;

const MODEL: &str = "SuiteDelivery";
const SEEDS: u64 = 8;
const STEPS: usize = 250;
const AT_ONCE: usize = 3;
const NEVER: i64 = -1;
const RESULT_WAIT_MINUTES: i64 = 5;
const GATE_TIMEOUT: Duration = Duration::from_secs(3_600);
const DELIVERED: Answer = Ok(SuitePeerResponse {
    status: 204,
    retry_after: None,
});
const DEFERRED: SuitePeerError = SuitePeerError::Deferred {
    retry_after: Duration::from_secs(30),
};

/// Steps, with what the job does next, that the seeds must reach together.
const EXPECTED: [(&str, &str); 10] = [
    ("Read", "calling"),
    ("Read", "claiming"),
    ("Read", "waiting"),
    ("Read", "refused"),
    ("Claim", "calling"),
    ("ReadAgain", "waiting"),
    ("Deliver", "delivered"),
    ("Fail", "waiting"),
    ("Defer", "waiting"),
    ("Crash", "waiting"),
];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn deliveries_at_once_change_the_link_as_the_model_does() -> TestResult {
    let mut seen = BTreeSet::new();
    let mut late_failures = 0;
    for seed in 1..=SEEDS {
        let mut driver = Driver::start(seed).await?;
        for _ in 0..STEPS {
            driver.step().await?;
        }
        driver.sink.finish().await?;
        seen.append(&mut driver.seen);
        late_failures += driver.late_failures;
    }
    for step in EXPECTED {
        assert!(seen.contains(&step), "no seed reached {step:?}");
    }
    assert!(late_failures > 0, "no failure came after a newer one");
    Ok(())
}

type Answer = Result<SuitePeerResponse, SuitePeerError>;

/// Where an attempt waits for the driver.
enum Stop {
    Store(oneshot::Sender<()>),
    Peer(oneshot::Sender<Answer>),
}

struct GatedPeer(mpsc::UnboundedSender<Stop>);

impl SuitePeerClient for GatedPeer {
    async fn exchange(
        &self,
        _: &ActivePeer,
        _: &ExchangeRequest,
    ) -> Result<ExchangeResponse, SuitePeerError> {
        Err(SuitePeerError::Transport)
    }
    async fn revoke(&self, _: &ActivePeer, _: SuiteSignedCall<'_>) -> Answer {
        Err(SuitePeerError::Transport)
    }
    async fn deliver(&self, _: &ActivePeer, _: SuiteSignedCall<'_>) -> Answer {
        let (answer, answered) = oneshot::channel();
        self.0
            .send(Stop::Peer(answer))
            .map_err(|_| SuitePeerError::Transport)?;
        answered.await.map_err(|_| SuitePeerError::Transport)?
    }
}

struct GatedPorts;

impl SuitePorts for GatedPorts {
    type Store = PostgresSuiteLinkStore;
    type Outbox = PostgresSuiteEventOutbox<Identities>;
    type Peer = GatedPeer;
    type Limiter = TestLimiter;
    type Replay = History;
    type Identities = Identities;
    type Clock = baukit_core::clock::SystemClock;
    type SecretRng = SeededSecretRng;
}

/// A pool with one connection. The first query opens it, and every later one waits for the driver.
fn gated_pool(pool: &PgPool, stops: mpsc::UnboundedSender<Stop>) -> PgPool {
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(GATE_TIMEOUT)
        .before_acquire(move |_, _| {
            let stops = stops.clone();
            Box::pin(async move {
                let (go, gate) = oneshot::channel();
                stops
                    .send(Stop::Store(go))
                    .map_err(|_| sqlx::Error::PoolClosed)?;
                gate.await.map_err(|_| sqlx::Error::PoolClosed)?;
                Ok(true)
            })
        })
        .connect_lazy_with((*pool.connect_options()).clone())
}

struct Attempt {
    task: JoinHandle<Result<DeliveryAction, SuiteServiceError>>,
    stops: mpsc::UnboundedReceiver<Stop>,
}

enum Reached {
    Stop(Stop),
    End(&'static str),
}

impl Attempt {
    fn start(fixture: &Fixture, now: Timestamp) -> Result<Self, Box<dyn Error>> {
        let (sender, stops) = mpsc::unbounded_channel();
        let context = &fixture.context;
        let service = baukit_suite::services::SuiteDeliveryService::<GatedPorts>::new(Arc::new(
            baukit_suite::services::SuiteContext::new(
                Arc::clone(&context.registry),
                Arc::clone(&context.catalog),
                SuiteDependencies {
                    store: Arc::new(PostgresSuiteLinkStore::new(gated_pool(
                        &fixture.db.pool,
                        sender.clone(),
                    ))),
                    outbox: Arc::clone(&context.outbox),
                    peer: Arc::new(GatedPeer(sender)),
                    limiter: context.limiter.clone(),
                    replay: Arc::clone(&context.replay),
                    identities: Arc::clone(&context.identities),
                    clock: baukit_core::clock::SystemClock,
                    secret_rng: SeededSecretRng::with_seed(0),
                },
                SuiteServiceConfig {
                    keys: Some(ring::postgres_keys(&fixture.db.pool)?),
                    initial_replay_days: 90,
                    share_xp: true,
                },
            ),
        ));
        let job = delivery(fixture.link, now);
        Ok(Self {
            task: tokio::spawn(async move { service.deliver(job, now).await }),
            stops,
        })
    }

    async fn next(&mut self) -> Result<Reached, Box<dyn Error>> {
        tokio::select! {
            biased;
            Some(stop) = self.stops.recv() => Ok(Reached::Stop(stop)),
            ended = &mut self.task => Ok(Reached::End(match ended?? {
                DeliveryAction::Delivered => "delivered",
                DeliveryAction::Disabled => "refused",
                DeliveryAction::Deferred { .. } | DeliveryAction::Retry { .. } => "waiting",
                other => return Err(format!("the delivery ended as {other:?}").into()),
            })),
        }
    }

    /// Lets the attempt use the store until it calls the peer or ends.
    async fn past_the_store(&mut self) -> Result<Reached, Box<dyn Error>> {
        loop {
            match self.next().await? {
                Reached::Stop(Stop::Store(go)) => {
                    go.send(()).map_err(|()| "the attempt is gone")?;
                }
                reached => return Ok(reached),
            }
        }
    }

    async fn crash(self) -> TestResult {
        self.task.abort();
        match self.task.await {
            Err(error) if error.is_cancelled() => Ok(()),
            other => Err(format!("the attempt did not stop: {other:?}").into()),
        }
    }
}

enum Stage {
    Taken,
    Claiming(Attempt, oneshot::Sender<()>),
    Calling(Attempt, oneshot::Sender<Answer>),
}

struct Job {
    id: u32,
    at: i64,
    stage: Stage,
}

/// The link row in the words of the model, with times in minutes since the start.
struct Row {
    disabled: bool,
    failures: u32,
    due: i64,
    probes: u32,
    failed_at: i64,
}

struct Fixture {
    db: common::TestDatabase,
    context: Arc<SuiteContext>,
    link: Uuid,
}

struct Driver {
    fixture: Fixture,
    base: Timestamp,
    clock: i64,
    jobs: Vec<Job>,
    waiting: Vec<u32>,
    created: u32,
    random: u64,
    sink: SelectedTraceSink,
    seen: BTreeSet<(&'static str, &'static str)>,
    late_failures: usize,
}

impl Driver {
    async fn start(seed: u64) -> Result<Self, Box<dyn Error>> {
        let (db, context, owner) = authorizer_fixture().await?;
        let service = SuiteLinkService::new(Arc::clone(&context));
        let (link, _) = exchange_link(&service, owner, None, None).await?;
        Ok(Self {
            fixture: Fixture {
                db,
                context,
                link: link.id,
            },
            base: Timestamp::from_second(Timestamp::now().as_second())?,
            clock: 0,
            jobs: Vec::new(),
            waiting: Vec::new(),
            created: 0,
            random: seed,
            sink: SelectedTraceSink::from_env(TraceRun::new("delivery_trace", seed)?),
            seen: BTreeSet::new(),
            late_failures: 0,
        })
    }

    fn below(&mut self, limit: usize) -> usize {
        self.random = self
            .random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.random >> 33).expect("31 bits fit") % limit
    }

    fn minutes(&self, time: Option<Timestamp>) -> Result<i64, Box<dyn Error>> {
        let Some(time) = time else {
            return Ok(NEVER);
        };
        let since = time.duration_since(self.base);
        let minutes = since.as_mins();
        if since != SignedDuration::from_mins(minutes) {
            return Err(format!("{time} is no time of the schedule").into());
        }
        Ok(minutes)
    }

    async fn row(&self) -> Result<Row, Box<dyn Error>> {
        let store = &self.fixture.context.store;
        let link = store.find_link(self.fixture.link).await?.ok_or("no link")?;
        Ok(Row {
            disabled: link.delivery_health == DeliveryHealth::Disabled,
            failures: link.consecutive_failures,
            due: self.minutes(link.next_probe_at)?,
            probes: link.failed_probes,
            failed_at: self.minutes(link.last_failure_at)?,
        })
    }

    async fn step(&mut self) -> TestResult {
        let choice = self.below(10);
        if self.jobs.is_empty() || (choice < 3 && self.jobs.len() < AT_ONCE) {
            return self.take().await;
        }
        if choice == 3 || choice == 4 {
            return self.tick().await;
        }
        let picked = self.below(self.jobs.len());
        let job = self.jobs.swap_remove(picked);
        match job.stage {
            Stage::Taken => self.read(job.id, job.at).await,
            Stage::Claiming(attempt, go) => self.claim(job.id, job.at, attempt, go).await,
            Stage::Calling(attempt, answer) => self.answer(job.id, job.at, attempt, answer).await,
        }
    }

    async fn take(&mut self) -> TestResult {
        let id = self.waiting.pop().unwrap_or_else(|| {
            self.created += 1;
            self.created
        });
        self.jobs.push(Job {
            id,
            at: self.clock,
            stage: Stage::Taken,
        });
        let row = self.row().await?;
        trace_event!(self.sink, model: MODEL, node: "worker", event: "Take",
            args: { job: id },
            state: { disabled: row.disabled, failures: row.failures, due: row.due,
                probes: row.probes, failed_at: row.failed_at });
        Ok(())
    }

    /// Jumps near the time of the next probe or past the wait for a result, where jobs race.
    async fn tick(&mut self) -> TestResult {
        let row = self.row().await?;
        let target = match self.below(5) {
            0 => self.clock + RESULT_WAIT_MINUTES,
            1 => row.due - RESULT_WAIT_MINUTES + 1,
            2 | 3 => row.due,
            _ => self.clock + 1,
        };
        self.clock = target.max(self.clock + 1);
        trace_event!(self.sink, model: MODEL, node: "clock", event: "Tick",
            args: { minute: self.clock },
            state: { disabled: row.disabled, failures: row.failures, due: row.due,
                probes: row.probes, failed_at: row.failed_at });
        Ok(())
    }

    async fn read(&mut self, id: u32, at: i64) -> TestResult {
        let now = self.base + SignedDuration::from_mins(at);
        let mut attempt = Attempt::start(&self.fixture, now)?;
        match attempt.next().await? {
            Reached::Stop(Stop::Store(go)) => {
                self.jobs.push(Job {
                    id,
                    at,
                    stage: Stage::Claiming(attempt, go),
                });
                self.record("Read", id, "claiming").await
            }
            reached => self.called_or_ended("Read", id, at, attempt, reached).await,
        }
    }

    async fn claim(
        &mut self,
        id: u32,
        at: i64,
        mut attempt: Attempt,
        go: oneshot::Sender<()>,
    ) -> TestResult {
        if self.below(10) == 0 {
            attempt.crash().await?;
            return self.ended("Crash", id, "waiting").await;
        }
        go.send(()).map_err(|()| "the attempt is gone")?;
        let reached = attempt.past_the_store().await?;
        let event = match reached {
            Reached::Stop(_) => "Claim",
            Reached::End(_) => "ReadAgain",
        };
        self.called_or_ended(event, id, at, attempt, reached).await
    }

    async fn answer(
        &mut self,
        id: u32,
        at: i64,
        mut attempt: Attempt,
        answer: oneshot::Sender<Answer>,
    ) -> TestResult {
        let before = self.row().await?;
        let (event, result) = match self.below(40) {
            0 => ("Deliver", DELIVERED),
            1..=3 if before.disabled => ("Deliver", DELIVERED),
            4 => ("Defer", Err(DEFERRED)),
            5..=15 if before.disabled => ("Defer", Err(DEFERRED)),
            16..=18 => {
                attempt.crash().await?;
                return self.ended("Crash", id, "waiting").await;
            }
            _ => ("Fail", Err(SuitePeerError::Transport)),
        };
        self.late_failures += usize::from(event == "Fail" && at < before.failed_at);
        answer.send(result).map_err(|_| "the attempt is gone")?;
        match attempt.past_the_store().await? {
            Reached::End(next) => self.ended(event, id, next).await,
            Reached::Stop(_) => Err("the attempt called the peer twice".into()),
        }
    }

    async fn called_or_ended(
        &mut self,
        event: &'static str,
        id: u32,
        at: i64,
        attempt: Attempt,
        reached: Reached,
    ) -> TestResult {
        match reached {
            Reached::End(next) => self.ended(event, id, next).await,
            Reached::Stop(Stop::Peer(answer)) => {
                self.jobs.push(Job {
                    id,
                    at,
                    stage: Stage::Calling(attempt, answer),
                });
                self.record(event, id, "calling").await
            }
            Reached::Stop(Stop::Store(_)) => Err("the attempt waits for the store".into()),
        }
    }

    async fn ended(&mut self, event: &'static str, id: u32, next: &'static str) -> TestResult {
        if next == "waiting" {
            self.waiting.push(id);
        }
        self.record(event, id, next).await
    }

    async fn record(&mut self, event: &'static str, id: u32, next: &'static str) -> TestResult {
        self.seen.insert((event, next));
        let row = self.row().await?;
        trace_event!(self.sink, model: MODEL, node: "worker", event: event,
            args: { job: id },
            state: { disabled: row.disabled, failures: row.failures, due: row.due,
                probes: row.probes, failed_at: row.failed_at, next: next });
        Ok(())
    }
}
