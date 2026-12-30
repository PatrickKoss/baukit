#![cfg(test)]
#![cfg(all(feature = "platform", feature = "trace-validation"))]
//! The CreditSpend trace test.
//!
//! Attempts ask for the same paid job through [`HubCredits`] over HTTP. A hub stand-in keeps the
//! reservations and can fail a request before or after it took effect. With `BAUKIT_TRACE_DIR`
//! set, every seed writes `CreditSpend/<test>-<seed>.ndjson`, which `models/trace-check.sh` checks
//! against `CreditSpendTrace.tla`.

use std::{
    collections::BTreeMap,
    error::Error,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::*;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use serde::Deserialize;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "CreditSpend";
const SUBJECT: &str = "suite-test|alice";
const PRODUCT: &str = "example";
const COST: u64 = 4;
const ATTEMPTS: [&str; 4] = ["a1", "a2", "a3", "a4"];
const SEEDS: u64 = 24;
const STEPS: usize = 60;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Fault {
    #[default]
    None,
    /// The request does not reach the ledger.
    Unreached,
    /// The ledger changes and the answer does not arrive.
    Lost,
}

/// The hub's reservations, by the key that created them.
#[derive(Default)]
struct Ledger {
    holds: BTreeMap<String, CreditReservation>,
    fault: Fault,
}
impl Ledger {
    fn status(&self, key: &str) -> Option<ReservationStatus> {
        self.holds.get(key).map(|hold| hold.status)
    }
    fn charged(&self) -> u64 {
        self.holds.values().filter_map(|hold| hold.charged).sum()
    }
    fn expire(&mut self, key: &str) -> bool {
        match self.holds.get_mut(key) {
            Some(hold) if hold.status == ReservationStatus::Pending => {
                hold.status = ReservationStatus::Expired;
                true
            }
            _ => false,
        }
    }
}
type SharedLedger = Arc<Mutex<Ledger>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReserveBody {
    amount: u64,
    idempotency_key: String,
}

fn failed() -> Response {
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}

fn conflict(code: &str) -> Response {
    let body = serde_json::json!({ "error": { "code": code } });
    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// Runs `request` unless the next fault keeps it from the ledger, and drops its answer when the
/// fault says so.
fn serve(ledger: &SharedLedger, request: impl FnOnce(&mut Ledger) -> Response) -> Response {
    let mut ledger = ledger.lock().expect("ledger");
    match std::mem::take(&mut ledger.fault) {
        Fault::None => request(&mut ledger),
        Fault::Unreached => failed(),
        Fault::Lost => {
            request(&mut ledger);
            failed()
        }
    }
}

async fn reserve(State(ledger): State<SharedLedger>, Json(body): Json<ReserveBody>) -> Response {
    serve(&ledger, |ledger| {
        let hold = ledger
            .holds
            .entry(body.idempotency_key)
            .or_insert_with(|| CreditReservation {
                id: Uuid::new_v4(),
                wallet: PRODUCT.into(),
                amount: body.amount,
                charged: None,
                status: ReservationStatus::Pending,
                expires_at: 0,
            });
        Json(&*hold).into_response()
    })
}

async fn finish(
    State(ledger): State<SharedLedger>,
    Path((id, action)): Path<(Uuid, String)>,
) -> Response {
    serve(&ledger, |ledger| {
        let Some(hold) = ledger.holds.values_mut().find(|hold| hold.id == id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        match (hold.status, action.as_str()) {
            (ReservationStatus::Pending, "settle") => {
                hold.status = ReservationStatus::Settled;
                hold.charged = Some(COST);
            }
            (ReservationStatus::Pending, _) => hold.status = ReservationStatus::Released,
            (ReservationStatus::Expired, "settle") => {
                return conflict("credits_reservation_expired");
            }
            (ReservationStatus::Released, "settle") | (ReservationStatus::Settled, "release") => {
                return conflict("credits_idempotency_conflict");
            }
            _ => {}
        }
        Json(&*hold).into_response()
    })
}

struct Hub {
    ledger: SharedLedger,
    credits: HubCredits,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Hub {
    async fn start() -> Result<Self, TestError> {
        let ledger = SharedLedger::default();
        let app = Router::new()
            .route("/platform/v1/credits/reservations", post(reserve))
            .route(
                "/platform/v1/credits/reservations/{id}/{action}",
                post(finish),
            )
            .with_state(Arc::clone(&ledger));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = HubClientConfig {
            api_url: format!("http://{}", listener.local_addr()?),
            token: Some(LiveSecret::fixed(Secret::new("example-token".into()))),
            ..HubClientConfig::default()
        };
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("hub stand-in");
        });
        let options = EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .without_circuit_breaker()
            .with_error_body_limit(16 * 1024)?;
        let client = HubClient::new(&config, PRODUCT, GuardedClient::new("hub", options)?)?;
        Ok(Self {
            ledger,
            credits: HubCredits::new(Arc::new(client)),
            server,
        })
    }
    fn fail_next(&self, fault: Fault) {
        self.ledger.lock().expect("ledger").fault = fault;
    }
    fn hold(&self, key: &str) -> &'static str {
        match self.ledger.lock().expect("ledger").status(key) {
            None => "none",
            Some(ReservationStatus::Pending) => "pending",
            Some(ReservationStatus::Settled) => "settled",
            Some(ReservationStatus::Released) => "released",
            Some(ReservationStatus::Expired) => "expired",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Start,
    Held(Uuid),
    Rejected(Uuid),
    Over,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Order {
    SettleFirst,
    RunFirst,
}

impl Order {
    fn name(self) -> &'static str {
        match self {
            Self::SettleFirst => "settle_first",
            Self::RunFirst => "run_first",
        }
    }
}

#[derive(Clone, Copy)]
struct Job {
    attempt: usize,
    reservation: Uuid,
    paid: bool,
    /// The number of the run that stored its result on the job row.
    result: Option<u32>,
}

/// A product that follows the credit protocol: a fresh key per attempt, the reservation on the
/// job row, and a worker that settles it before or after it runs the job, as `order` says.
struct Product {
    order: Order,
    run: String,
    hub: Hub,
    phases: [Phase; 4],
    job: Option<Job>,
    runs: u32,
    sink: SelectedTraceSink,
}

impl Product {
    async fn new(order: Order, test: &str, seed: u64) -> Result<Self, TestError> {
        Ok(Self {
            order,
            run: format!("{test}-{seed}"),
            hub: Hub::start().await?,
            phases: [Phase::Start; 4],
            job: None,
            runs: 0,
            sink: SelectedTraceSink::from_env(TraceRun::new(test, seed)?),
        })
    }

    fn key(attempt: usize) -> &'static str {
        ATTEMPTS[attempt]
    }

    async fn reserve(&mut self, attempt: usize, fault: Fault) -> Result<(), TestError> {
        let key = Self::key(attempt);
        self.hub.fail_next(fault);
        let answer = match self.hub.credits.reserve(SUBJECT, COST, key).await {
            Ok(CreditHold::Reserved(hold)) => {
                self.phases[attempt] = Phase::Held(hold.id);
                "held"
            }
            Err(
                CreditsError::AlreadySettled { .. }
                | CreditsError::AlreadyReleased
                | CreditsError::ReservationExpired,
            ) => {
                self.phases[attempt] = Phase::Over;
                "refused"
            }
            Err(CreditsError::Unavailable | CreditsError::CoolingDown { .. }) => unanswered(fault),
            other => return Err(format!("{}: reserve answered {other:?}", self.run).into()),
        };
        trace_event!(self.sink, model: MODEL, node: ATTEMPTS[attempt], event: "Reserve",
            args: { attempt: ATTEMPTS[attempt], key: key, answer: answer },
            state: { hold: self.hub.hold(key) });
        Ok(())
    }

    /// The transaction that writes the job row, or finds one, or fails.
    async fn enqueue(&mut self, attempt: usize, reservation: Uuid, fails: bool) {
        if fails || self.job.is_some() {
            self.phases[attempt] = Phase::Rejected(reservation);
            trace_event!(self.sink, model: MODEL, node: ATTEMPTS[attempt], event: "RejectJob",
                args: { attempt: ATTEMPTS[attempt] }, state: {});
            return;
        }
        self.phases[attempt] = Phase::Over;
        self.job = Some(Job {
            attempt,
            reservation,
            paid: false,
            result: None,
        });
        trace_event!(self.sink, model: MODEL, node: ATTEMPTS[attempt], event: "CreateJob",
            args: { attempt: ATTEMPTS[attempt], order: self.order.name() }, state: {});
    }

    async fn release(
        &mut self,
        attempt: usize,
        reservation: Uuid,
        fault: Fault,
    ) -> Result<(), TestError> {
        let key = Self::key(attempt);
        self.hub.fail_next(fault);
        let answer = match self.hub.credits.release(reservation).await {
            Ok(hold) if hold.status == ReservationStatus::Expired => "expired",
            Ok(_) => "released",
            Err(CreditsError::Unavailable | CreditsError::CoolingDown { .. }) => unanswered(fault),
            other => return Err(format!("{}: release answered {other:?}", self.run).into()),
        };
        if matches!(answer, "released" | "expired") {
            self.phases[attempt] = Phase::Over;
        }
        trace_event!(self.sink, model: MODEL, node: ATTEMPTS[attempt], event: "Release",
            args: { attempt: ATTEMPTS[attempt], answer: answer },
            state: { hold: self.hub.hold(key) });
        Ok(())
    }

    async fn settle(&mut self, fault: Fault) -> Result<(), TestError> {
        let Some(job) = &mut self.job else {
            return Ok(());
        };
        self.hub.fail_next(fault);
        let answer = match self.hub.credits.settle(job.reservation, COST).await {
            Ok(_) => {
                job.paid = true;
                "settled"
            }
            Err(CreditsError::Unavailable | CreditsError::CoolingDown { .. }) => unanswered(fault),
            Err(CreditsError::ReservationExpired) => "expired",
            other => return Err(format!("{}: settle answered {other:?}", self.run).into()),
        };
        trace_event!(self.sink, model: MODEL, node: "worker", event: "Settle",
            args: { attempt: ATTEMPTS[job.attempt], answer: answer },
            state: { hold: self.hub.hold(Self::key(job.attempt)) });
        if answer == "expired" && job.result.is_none() {
            self.job = None;
            trace_event!(self.sink, model: MODEL, node: "worker", event: "DropJob",
                args: {}, state: {});
        }
        Ok(())
    }

    async fn run_job(&mut self) {
        self.runs += 1;
        if let Some(job) = &mut self.job {
            job.result.get_or_insert(self.runs);
        }
        trace_event!(self.sink, model: MODEL, node: "worker", event: "Run", args: {}, state: {});
    }

    async fn redeliver(&mut self) {
        if let Some(job) = &mut self.job {
            job.paid &= self.order == Order::RunFirst;
            trace_event!(self.sink, model: MODEL, node: "queue", event: "Redeliver",
                args: {}, state: {});
        }
    }

    async fn expire(&self, attempt: usize) {
        let key = Self::key(attempt);
        if self.hub.ledger.lock().expect("ledger").expire(key) {
            trace_event!(self.sink, model: MODEL, node: "hub", event: "Expire",
                args: { key: key }, state: { hold: self.hub.hold(key) });
        }
    }

    async fn work(&mut self, fault: Fault, redelivered: bool) -> Result<(), TestError> {
        match self.job {
            Some(_) if redelivered => self.redeliver().await,
            Some(job) if job.paid => self.run_job().await,
            Some(_) => self.settle(fault).await?,
            None => {}
        }
        Ok(())
    }

    async fn ask(
        &mut self,
        attempt: usize,
        fault: Fault,
        enqueue_fails: bool,
    ) -> Result<(), TestError> {
        match self.phases[attempt] {
            Phase::Start => self.reserve(attempt, fault).await?,
            Phase::Held(hold) => self.enqueue(attempt, hold, enqueue_fails).await,
            Phase::Rejected(hold) => self.release(attempt, hold, fault).await?,
            Phase::Over => {}
        }
        Ok(())
    }

    fn charged(&self) -> u64 {
        self.hub.ledger.lock().expect("ledger").charged()
    }

    fn job_hold(&self) -> &'static str {
        self.job
            .map_or("none", |job| self.hub.hold(Self::key(job.attempt)))
    }

    fn assert_charged_once(&self) {
        let charged = self.charged();
        assert!(charged <= COST, "{}: charged {charged}", self.run);
        if self.runs > 0 {
            let may_be_unpaid =
                self.order == Order::RunFirst && matches!(self.job_hold(), "pending" | "expired");
            assert!(
                charged == COST || may_be_unpaid,
                "{}: the job ran unpaid",
                self.run
            );
        }
    }

    /// One delivery to the worker of a product that runs first. A stored result is never dropped,
    /// so only the settle is left to repeat.
    async fn work_run_first(
        &mut self,
        fault: Fault,
        settle_early: bool,
        redelivered: bool,
    ) -> Result<(), TestError> {
        match self.job {
            Some(_) if redelivered => self.redeliver().await,
            Some(job) if job.result.is_none() && !settle_early => self.run_job().await,
            Some(job) if !job.paid => self.settle(fault).await?,
            _ => {}
        }
        Ok(())
    }

    async fn random_walk(&mut self, seed: u64) -> Result<(), TestError> {
        let mut random = Random(seed);
        for _ in 0..STEPS {
            let fault = match random.below(5) {
                0 => Fault::Lost,
                1 => Fault::Unreached,
                _ => Fault::None,
            };
            let attempt = random.below(ATTEMPTS.len());
            let unlucky = random.below(4) == 0;
            match random.below(16) {
                0 => self.expire(attempt).await,
                1..=5 if self.order == Order::RunFirst => {
                    let settle_early = random.below(2) == 0;
                    self.work_run_first(fault, settle_early, unlucky).await?;
                }
                1..=5 => self.work(fault, unlucky).await?,
                _ => self.ask(attempt, fault, unlucky).await?,
            }
            self.assert_charged_once();
        }
        Ok(())
    }
}

fn unanswered(fault: Fault) -> &'static str {
    match fault {
        Fault::Lost => "lost",
        Fault::Unreached | Fault::None => "unreached",
    }
}

#[tokio::test]
async fn random_schedules_charge_once_and_match_the_model() -> Result<(), TestError> {
    let mut paid_runs = 0;
    for seed in 1..=SEEDS {
        let mut product = Product::new(Order::SettleFirst, "credit_spend", seed).await?;
        product.random_walk(seed).await?;
        paid_runs += product.runs;
        product.sink.finish().await?;
    }
    assert!(paid_runs > 0, "no seed ran the job");
    Ok(())
}

#[tokio::test]
async fn a_job_that_runs_twice_is_charged_once() -> Result<(), TestError> {
    let mut product = Product::new(Order::SettleFirst, "credit_spend_twice", 1).await?;
    product.ask(0, Fault::Lost, false).await?;
    product.ask(0, Fault::None, false).await?;
    product.ask(0, Fault::None, false).await?;
    product.work(Fault::Lost, false).await?;
    product.work(Fault::None, false).await?;
    product.work(Fault::None, false).await?;
    product.work(Fault::None, true).await?;
    product.work(Fault::None, false).await?;
    product.work(Fault::None, false).await?;
    assert_eq!(product.runs, 2);
    assert_eq!(product.charged(), COST);
    product.sink.finish().await?;
    Ok(())
}

#[tokio::test]
async fn random_schedules_that_run_first_keep_the_result_and_charge_once() -> Result<(), TestError>
{
    let (mut charged, mut expired) = (0, 0);
    for seed in 1..=SEEDS {
        let mut product = Product::new(Order::RunFirst, "credit_spend_run_first", seed).await?;
        product.random_walk(seed).await?;
        if product.runs > 0 {
            product.settle(Fault::None).await?;
            let result = product.job.and_then(|job| job.result);
            assert_eq!((product.runs, result), (1, Some(1)), "{}", product.run);
            match product.job_hold() {
                "settled" => charged += 1,
                "expired" => expired += 1,
                hold => return Err(format!("{}: the hold is {hold}", product.run).into()),
            }
            product.assert_charged_once();
        }
        product.sink.finish().await?;
    }
    assert!(charged > 0, "no seed charged a job");
    assert!(expired > 0, "no hold expired after the run");
    Ok(())
}

#[tokio::test]
async fn a_result_outlives_failed_settles_and_is_charged_once_after_the_repeat()
-> Result<(), TestError> {
    let mut product = Product::new(Order::RunFirst, "credit_spend_open_settle", 1).await?;
    product.ask(0, Fault::None, false).await?;
    product.ask(0, Fault::None, false).await?;
    for _ in 0..3 {
        product.settle(Fault::Unreached).await?;
    }
    product.run_job().await;
    product.settle(Fault::Unreached).await?;
    assert_eq!(product.charged(), 0);
    assert_eq!(product.job.and_then(|job| job.result), Some(1));

    product.work_run_first(Fault::None, false, true).await?;
    product.work_run_first(Fault::Lost, false, false).await?;
    product.work_run_first(Fault::None, false, false).await?;
    product.work_run_first(Fault::None, false, false).await?;
    assert_eq!(product.runs, 1);
    assert_eq!(product.job.and_then(|job| job.result), Some(1));
    assert_eq!(product.charged(), COST);
    product.sink.finish().await?;
    Ok(())
}

#[tokio::test]
async fn a_second_delivery_of_a_paid_job_needs_no_second_settle() -> Result<(), TestError> {
    let mut product = Product::new(Order::RunFirst, "credit_spend_paid_redelivery", 1).await?;
    product.ask(0, Fault::None, false).await?;
    product.ask(0, Fault::None, false).await?;
    product.settle(Fault::None).await?;
    product.run_job().await;
    product.redeliver().await;
    product.run_job().await;
    assert_eq!(product.runs, 2);
    assert_eq!(product.charged(), COST);
    product.sink.finish().await?;
    Ok(())
}

/// The first attempt gives its hold back because the job could not be written.
#[tokio::test]
async fn a_retry_after_a_failed_enqueue_pays_for_the_job() -> Result<(), TestError> {
    let mut product = Product::new(Order::SettleFirst, "credit_spend_retry", 1).await?;
    product.ask(0, Fault::None, false).await?;
    product.ask(0, Fault::None, true).await?;
    product.ask(0, Fault::None, false).await?;
    product.ask(1, Fault::None, false).await?;
    product.ask(1, Fault::None, false).await?;
    product.work(Fault::None, false).await?;
    product.work(Fault::None, false).await?;
    assert_eq!(product.runs, 1);
    assert_eq!(product.charged(), COST);
    product.sink.finish().await?;
    Ok(())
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
