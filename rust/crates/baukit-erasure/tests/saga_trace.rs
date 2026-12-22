#![cfg(feature = "trace-validation")]
//! M-06 in model shape: the ErasureSaga trace test.
//!
//! One subject per seed, on real Postgres. The driver holds every process at a
//! gate and picks the next step at random among the ones the model enables:
//! the erase request (`ErasureService::erase` with a product erasure that
//! waits after the subject lock and after its DELETE), an operator who cancels a
//! job or requeues a failed one, the request's inline identity attempt, a `WorkerRunner` with `IdentityDeletionHandler`, a fake IdP whose
//! answers go through `kernel::deletion_status_outcome`, logins, and product
//! writes through `begin_guarded_write`. A write started while the erase holds
//! the subject lock blocks on it and is answered after the commit or rollback.
//! With `BAUKIT_TRACE_DIR` set, every seed writes
//! `ErasureSaga/saga_trace-<seed>.ndjson`, and `models/trace-check.sh` checks it
//! against `ErasureSagaTrace.tla`. Without it the test still asserts the
//! model's invariants on the database.
#[path = "support/postgres_database.rs"]
mod postgres_database;

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use baukit_erasure::{
    ErasureError, ErasureOutcome, ErasureService, IDENTITY_DELETE_JOB_TYPE, IdentityAccountDeleter,
    IdentityDeletionError, IdentityDeletionHandler, IdentityRetention, PostgresErasureStore,
    ProductErasure, kernel::deletion_status_outcome,
};
use baukit_jobs::{JobStore as _, PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::Timestamp;
use postgres_database::database;
use sqlx::PgPool;
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

type TestError = Box<dyn Error + Send + Sync>;
type EraseTask = JoinHandle<Result<ErasureOutcome, ErasureError>>;
type RequestTask = JoinHandle<Result<bool, ErasureError>>;
type WorkerTask = JoinHandle<Result<(), baukit_jobs::RunnerError>>;

const MODEL: &str = "ErasureSaga";
const PROVIDER: &str = "test";
const SEEDS: u64 = 12;
const STEPS: usize = 30;
const MAX_ATTEMPTS: u32 = 2;
const INLINE_TIMEOUT: Duration = Duration::from_secs(30);
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(5);

/// An IdP answer to a DELETE, as the model names it.
#[derive(Clone, Copy, Debug)]
enum Answer {
    Ok,
    Missing404,
    Other404,
    Retryable,
}

impl Answer {
    const fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Missing404 => "404missing",
            Self::Other404 => "404other",
            Self::Retryable => "retryable",
        }
    }

    /// The HTTP answer the provider sends, classified by the production kernel.
    const fn outcome(self) -> Result<(), IdentityDeletionError> {
        match self {
            Self::Ok => deletion_status_outcome(204, false),
            Self::Missing404 => deletion_status_outcome(404, true),
            Self::Other404 => deletion_status_outcome(404, false),
            Self::Retryable => deletion_status_outcome(503, false),
        }
    }
}

/// One IdP endpoint as seen by one caller. Each call waits for the driver's answer.
#[derive(Clone)]
struct ScriptedIdp {
    calls: mpsc::UnboundedSender<oneshot::Sender<Answer>>,
    exists: Arc<AtomicBool>,
}

impl IdentityAccountDeleter for ScriptedIdp {
    async fn delete_account(&self, _subject: &str) -> Result<(), IdentityDeletionError> {
        let (reply, answer) = oneshot::channel();
        self.calls
            .send(reply)
            .map_err(|_| IdentityDeletionError::Retryable)?;
        let answer = answer.await.map_err(|_| IdentityDeletionError::Retryable)?;
        if matches!(answer, Answer::Ok) {
            self.exists.store(false, Ordering::SeqCst);
        }
        answer.outcome()
    }
}

enum Stage {
    Locked,
    Erased(Vec<i32>),
}

enum Verdict {
    Proceed,
    Crash,
}

/// Product erasure that stops after the subject lock and after its DELETE.
struct GatedProduct {
    arrivals: mpsc::UnboundedSender<(Stage, oneshot::Sender<Verdict>)>,
}

impl GatedProduct {
    async fn wait(&self, stage: Stage) -> Result<(), sqlx::Error> {
        let (reply, verdict) = oneshot::channel();
        self.arrivals
            .send((stage, reply))
            .map_err(|_| sqlx::Error::PoolClosed)?;
        match verdict.await {
            Ok(Verdict::Proceed) => Ok(()),
            Ok(Verdict::Crash) | Err(_) => {
                Err(sqlx::Error::Protocol("erase handler crashed".into()))
            }
        }
    }
}

impl ProductErasure for GatedProduct {
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        self.wait(Stage::Locked).await?;
        let deleted =
            sqlx::query_scalar("DELETE FROM product_rows WHERE subject = $1 RETURNING tag")
                .bind(subject)
                .fetch_all(connection)
                .await?;
        self.wait(Stage::Erased(deleted)).await
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn erasure_saga_trace_matches_the_model() -> Result<(), TestError> {
    let (_container, pool, store) = database().await.map_err(|error| error.to_string())?;
    sqlx::raw_sql("CREATE TABLE product_rows (subject text NOT NULL, tag integer NOT NULL)")
        .execute(&pool)
        .await?;
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("saga_trace", seed)?);
        let (saga, shutdown, worker) = Saga::start(seed, &sink, &pool, &store).await?;
        let result = saga.run().await;
        shutdown.trigger();
        worker.await??;
        result?;
        sink.finish().await?;
    }
    Ok(())
}

enum Phase {
    Idle,
    Locked(oneshot::Sender<Verdict>, EraseTask),
    Erased(oneshot::Sender<Verdict>, EraseTask),
    Committed(oneshot::Sender<Answer>, EraseTask),
    Done,
}

#[derive(Clone, Copy)]
enum Step {
    Login,
    Request,
    Erase,
    Worker,
    Requeue,
    Cancel,
}

/// What the worker's answer led to: the next claim, or a job status with no claim yet.
enum AfterAnswer {
    Claimed(oneshot::Sender<Answer>),
    Settled(String),
}

struct Saga<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    seed: u64,
    pool: PgPool,
    store: PostgresErasureStore,
    service: Arc<ErasureService<ScriptedIdp>>,
    product: Arc<GatedProduct>,
    subject: String,
    exists: Arc<AtomicBool>,
    arrivals: mpsc::UnboundedReceiver<(Stage, oneshot::Sender<Verdict>)>,
    inline_calls: mpsc::UnboundedReceiver<oneshot::Sender<Answer>>,
    worker_calls: mpsc::UnboundedReceiver<oneshot::Sender<Answer>>,
    phase: Phase,
    crashed: bool,
    failed: bool,
    parked: Option<RequestTask>,
    worker_call: Option<oneshot::Sender<Answer>>,
    now: i32,
    auth_at: i32,
    auth_time: Timestamp,
    erased_at: Option<i32>,
}

impl<'a> Saga<'a> {
    async fn start(
        seed: u64,
        sink: &'a SelectedTraceSink,
        pool: &PgPool,
        store: &PostgresErasureStore,
    ) -> Result<(Self, ShutdownToken, WorkerTask), TestError> {
        let subject = format!("saga-{seed}");
        sqlx::query("INSERT INTO product_rows (subject, tag) VALUES ($1, 0)")
            .bind(&subject)
            .execute(pool)
            .await?;
        let exists = Arc::new(AtomicBool::new(true));
        let (inline_tx, inline_calls) = mpsc::unbounded_channel();
        let (worker_tx, worker_calls) = mpsc::unbounded_channel();
        let (arrivals_tx, arrivals) = mpsc::unbounded_channel();
        let service = ErasureService::new(
            store.clone(),
            IdentityRetention::Delete {
                deleter: ScriptedIdp {
                    calls: inline_tx,
                    exists: Arc::clone(&exists),
                },
                provider_id: PROVIDER.into(),
                inline_timeout: INLINE_TIMEOUT,
                max_attempts: MAX_ATTEMPTS,
            },
        )?;
        let runner = WorkerRunner::new(
            Arc::new(PostgresJobStore::new(pool.clone())),
            Arc::new(IdentityDeletionHandler::new(
                store.clone(),
                PROVIDER.into(),
                ScriptedIdp {
                    calls: worker_tx,
                    exists: Arc::clone(&exists),
                },
            )),
            WorkerConfig {
                concurrency: 1,
                poll_interval: Duration::from_millis(10),
                idle_poll_max: Duration::from_millis(20),
                retry_initial: Duration::from_millis(10),
                retry_max: Duration::from_millis(10),
                ..WorkerConfig::default()
            },
        )?;
        let shutdown = ShutdownToken::new(Duration::from_secs(1));
        let worker = tokio::spawn(runner.run(shutdown.clone()));
        let saga = Saga {
            sink,
            random: Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            seed,
            pool: pool.clone(),
            store: store.clone(),
            service: Arc::new(service),
            product: Arc::new(GatedProduct {
                arrivals: arrivals_tx,
            }),
            subject,
            exists,
            arrivals,
            inline_calls,
            worker_calls,
            phase: Phase::Idle,
            crashed: false,
            failed: false,
            parked: None,
            worker_call: None,
            now: 0,
            auth_at: 0,
            auth_time: Timestamp::now(),
            erased_at: None,
        };
        Ok((saga, shutdown, worker))
    }

    async fn run(mut self) -> Result<(), TestError> {
        for _ in 0..STEPS {
            let enabled = self.enabled();
            let step = *enabled
                .get(self.random.below(enabled.len()))
                .ok_or("no step enabled")?;
            self.step(step).await?;
        }
        while !matches!(self.phase, Phase::Done) {
            self.erase_step(false).await?;
        }
        if let Some(parked) = self.parked.take() {
            self.answer_request(parked).await?;
        }
        while self.worker_call.is_some() {
            self.worker_step().await?;
        }
        self.assert_terminal().await
    }

    fn enabled(&self) -> Vec<Step> {
        let mut steps = vec![Step::Erase];
        if self.parked.is_none() {
            steps.extend([Step::Login, Step::Request]);
        }
        if self.worker_call.is_some() {
            steps.push(Step::Worker);
        }
        let reserved = matches!(self.phase, Phase::Committed(..)) && !self.failed;
        if self.worker_call.is_some() || reserved {
            steps.push(Step::Cancel);
        }
        if self.failed && matches!(self.phase, Phase::Done) {
            steps.push(Step::Requeue);
        }
        if matches!(self.phase, Phase::Done) {
            steps.retain(|step| !matches!(step, Step::Erase));
        }
        steps
    }

    async fn step(&mut self, step: Step) -> Result<(), TestError> {
        match step {
            Step::Login => self.login().await,
            Step::Request => self.request().await,
            Step::Erase => {
                let crash = !self.crashed && self.random.below(4) == 0;
                self.erase_step(crash).await
            }
            Step::Worker => self.worker_step().await,
            Step::Requeue => self.requeue().await,
            Step::Cancel => self.cancel().await,
        }
    }

    async fn login(&mut self) -> Result<(), TestError> {
        self.now += 1;
        trace_event!(self.sink, model: MODEL, node: "clock", event: "Tick",
            args: { subject: self.subject.as_str() }, state: { now: self.now });
        self.auth_at = self.now;
        self.auth_time = Timestamp::now();
        trace_event!(self.sink, model: MODEL, node: "user", event: "Login",
            args: { subject: self.subject.as_str() }, state: { authAt: self.auth_at });
        Ok(())
    }

    fn spawn_request(&self) -> RequestTask {
        let store = self.store.clone();
        let subject = self.subject.clone();
        let (tag, auth_time) = (self.auth_at, self.auth_time);
        tokio::spawn(async move {
            let mut transaction = match store.begin_guarded_write(&subject, Some(auth_time)).await {
                Ok(transaction) => transaction,
                Err(ErasureError::ProfileErased) => return Ok(false),
                Err(error) => return Err(error),
            };
            sqlx::query("INSERT INTO product_rows (subject, tag) VALUES ($1, $2)")
                .bind(&subject)
                .bind(tag)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            Ok(true)
        })
    }

    async fn request(&mut self) -> Result<(), TestError> {
        let task = self.spawn_request();
        if matches!(self.phase, Phase::Locked(..) | Phase::Erased(..)) {
            self.parked = Some(task);
            return Ok(());
        }
        self.answer_request(task).await
    }

    async fn answer_request(&self, task: RequestTask) -> Result<(), TestError> {
        let wrote = tokio::time::timeout(WAIT, task).await???;
        if wrote {
            let stale = self.erased_at.is_some_and(|erased| self.auth_at <= erased)
                || (self.erased_at.is_some() && self.op().await? != "completed");
            let rows = self.rows().await?;
            trace_event!(self.sink, model: MODEL, node: "request", event: "RequestGuarded",
                args: { subject: self.subject.as_str() }, state: { rows: rows });
            // Logged first, so a broken fence leaves the line TLC rejects.
            assert!(!stale, "seed {}: admitted a fenced session", self.seed);
        } else {
            trace_event!(self.sink, model: MODEL, node: "request", event: "RequestRejected",
                args: { subject: self.subject.as_str() }, state: {});
        }
        Ok(())
    }

    async fn erase_step(&mut self, crash: bool) -> Result<(), TestError> {
        match std::mem::replace(&mut self.phase, Phase::Done) {
            Phase::Idle => self.erase_lock().await,
            Phase::Locked(gate, task) if crash => self.erase_crash(gate, task).await,
            Phase::Locked(gate, task) => self.erase_product(gate, task).await,
            Phase::Erased(gate, task) if crash => self.erase_crash(gate, task).await,
            Phase::Erased(gate, task) => self.erase_commit(gate, task).await,
            Phase::Committed(call, task) => self.inline(call, task).await,
            Phase::Done => Ok(()),
        }
    }

    async fn erase_lock(&mut self) -> Result<(), TestError> {
        let service = Arc::clone(&self.service);
        let product = Arc::clone(&self.product);
        let subject = self.subject.clone();
        let key = format!("saga-trace-key-{}", self.seed);
        let auth_time = self.auth_time;
        let task = tokio::spawn(async move {
            service
                .erase(&subject, Some(auth_time), &key, &*product)
                .await
        });
        let (stage, gate) = recv(&mut self.arrivals).await?;
        assert!(
            matches!(stage, Stage::Locked),
            "erase must stop at the lock first"
        );
        trace_event!(self.sink, model: MODEL, node: "erase", event: "EraseLock",
            args: { subject: self.subject.as_str() }, state: {});
        self.phase = Phase::Locked(gate, task);
        Ok(())
    }

    async fn erase_product(
        &mut self,
        gate: oneshot::Sender<Verdict>,
        task: EraseTask,
    ) -> Result<(), TestError> {
        send(gate, Verdict::Proceed)?;
        let (stage, gate) = recv(&mut self.arrivals).await?;
        let Stage::Erased(deleted) = stage else {
            return Err("erase must stop after its DELETE".into());
        };
        trace_event!(self.sink, model: MODEL, node: "erase", event: "EraseProduct",
            args: { subject: self.subject.as_str() }, state: { deleted: deleted });
        self.phase = Phase::Erased(gate, task);
        Ok(())
    }

    /// The rollback releases the lock, so a parked request may write its row before the rows are
    /// read. That row belongs to its own step.
    async fn erase_crash(
        &mut self,
        gate: oneshot::Sender<Verdict>,
        task: EraseTask,
    ) -> Result<(), TestError> {
        let before = self.rows().await?;
        send(gate, Verdict::Crash)?;
        let result = tokio::time::timeout(WAIT, task).await??;
        assert!(
            matches!(result, Err(ErasureError::Database(_))),
            "a crashed erase rolls back"
        );
        self.crashed = true;
        let mut rows = self.rows().await?;
        if self.parked.is_some() && !before.contains(&self.auth_at) {
            rows.retain(|tag| *tag != self.auth_at);
        }
        trace_event!(self.sink, model: MODEL, node: "erase", event: "EraseCrash",
            args: { subject: self.subject.as_str() }, state: { rows: rows });
        self.phase = Phase::Idle;
        self.answer_parked().await
    }

    /// The commit is done when the inline attempt calls the IdP.
    async fn erase_commit(
        &mut self,
        gate: oneshot::Sender<Verdict>,
        task: EraseTask,
    ) -> Result<(), TestError> {
        send(gate, Verdict::Proceed)?;
        let call = recv(&mut self.inline_calls).await?;
        self.erased_at = Some(self.now);
        let (op, job, rows) = (self.op().await?, self.job().await?, self.rows().await?);
        trace_event!(self.sink, model: MODEL, node: "erase", event: "EraseCommit",
            args: { subject: self.subject.as_str() }, state: { op: op, job: job, rows: rows });
        self.phase = Phase::Committed(call, task);
        self.answer_parked().await
    }

    async fn answer_parked(&mut self) -> Result<(), TestError> {
        match self.parked.take() {
            Some(task) => self.answer_request(task).await,
            None => Ok(()),
        }
    }

    /// A failed attempt releases the reserved job before `erase` returns, so the runner can claim
    /// it before the status read. A running job with a new attempt was pending after `Inline`.
    async fn inline(
        &mut self,
        call: oneshot::Sender<Answer>,
        task: EraseTask,
    ) -> Result<(), TestError> {
        let answer = self.answer();
        let attempts = self.attempts().await?;
        send(call, answer)?;
        tokio::time::timeout(WAIT, task).await???;
        let job = self.job().await?;
        let claimed = job == "running" && self.attempts().await? > attempts;
        let job = if claimed { "pending".into() } else { job };
        self.log_job("inline", "Inline", answer, &job).await?;
        self.phase = Phase::Done;
        self.await_claim().await
    }

    async fn worker_step(&mut self) -> Result<(), TestError> {
        let Some(call) = self.worker_call.take() else {
            return Ok(());
        };
        let answer = self.answer();
        let attempts = self.attempts().await?;
        send(call, answer)?;
        let requeued = tokio::time::timeout(WAIT, async {
            loop {
                if let Ok(call) = self.worker_calls.try_recv() {
                    return Ok::<_, TestError>(AfterAnswer::Claimed(call));
                }
                let job = self.job().await?;
                let next_attempt = self.attempts().await? > attempts;
                if job == "done" || job == "failed" || (job == "pending" && !next_attempt) {
                    return Ok(AfterAnswer::Settled(job));
                }
                tokio::time::sleep(POLL).await;
            }
        })
        .await??;
        match requeued {
            // The runner requeued the job and a worker already claimed it again.
            AfterAnswer::Claimed(call) => {
                self.log_job("worker", "WorkerDelete", answer, "pending")
                    .await?;
                self.log_claim(call).await
            }
            // Logs the status the poll saw: a second read can already see the next claim.
            AfterAnswer::Settled(job) => {
                self.log_job("worker", "WorkerDelete", answer, &job).await?;
                self.failed = job == "failed";
                self.await_claim().await
            }
        }
    }

    /// The operator requeues the failed job. The runner may claim it before the operation is
    /// read, but cannot finish before the driver answers, so both are pending after the requeue.
    async fn requeue(&mut self) -> Result<(), TestError> {
        let failed: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT id FROM job_outbox WHERE payload->>'subject' = $1 AND status = 'failed'",
        )
        .bind(&self.subject)
        .fetch_all(&self.pool)
        .await?;
        let requeued = PostgresJobStore::new(self.pool.clone())
            .requeue_failed(IDENTITY_DELETE_JOB_TYPE, &failed)
            .await?;
        assert_eq!(requeued, failed, "seed {}: job not requeued", self.seed);
        self.failed = false;
        let op = self.op().await?;
        trace_event!(self.sink, model: MODEL, node: "operator", event: "OperatorRequeue",
            args: { subject: self.subject.as_str() }, state: { op: op, job: "pending" });
        self.await_claim().await
    }

    /// Cancels the job: the one reserved for the inline attempt at once, a running one by request.
    async fn cancel(&mut self) -> Result<(), TestError> {
        let job: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM job_outbox WHERE payload->>'subject' = $1")
                .bind(&self.subject)
                .fetch_one(&self.pool)
                .await?;
        PostgresJobStore::new(self.pool.clone())
            .request_cancellation(job, Timestamp::now())
            .await?;
        let requested: bool = sqlx::query_scalar(
            "SELECT cancel_requested_at IS NOT NULL FROM job_outbox WHERE id = $1",
        )
        .bind(job)
        .fetch_one(&self.pool)
        .await?;
        let (op, job) = (self.op().await?, self.job().await?);
        self.failed = job == "failed";
        trace_event!(self.sink, model: MODEL, node: "operator", event: "OperatorCancel",
            args: { subject: self.subject.as_str() },
            state: { op: op, job: job, cancelReq: requested });
        Ok(())
    }

    /// A pending job is claimed next; the runner may already have claimed it.
    async fn await_claim(&mut self) -> Result<(), TestError> {
        let job = self.job().await?;
        if job != "pending" && job != "running" {
            return Ok(());
        }
        let call = recv(&mut self.worker_calls).await?;
        self.log_claim(call).await
    }

    async fn log_claim(&mut self, call: oneshot::Sender<Answer>) -> Result<(), TestError> {
        let attempts = self.attempts().await?;
        trace_event!(self.sink, model: MODEL, node: "worker", event: "Claim",
            args: { subject: self.subject.as_str() }, state: { attempts: attempts });
        self.worker_call = Some(call);
        Ok(())
    }

    async fn log_job(
        &self,
        node: &str,
        event: &str,
        answer: Answer,
        job: &str,
    ) -> Result<(), TestError> {
        let (op, account) = (self.op().await?, self.account());
        trace_event!(self.sink, model: MODEL, node: node, event: event,
            args: { subject: self.subject.as_str(), answer: answer.name() },
            state: { op: op, job: job, account: account });
        Ok(())
    }

    /// An answer the IdP can give now (the model's `Possible`).
    fn answer(&mut self) -> Answer {
        let present = if self.exists.load(Ordering::SeqCst) {
            Answer::Ok
        } else {
            Answer::Missing404
        };
        match self.random.below(6) {
            0 => Answer::Other404,
            1 | 2 => Answer::Retryable,
            _ => present,
        }
    }

    fn account(&self) -> &'static str {
        if self.exists.load(Ordering::SeqCst) {
            "exists"
        } else {
            "deleted"
        }
    }

    async fn op(&self) -> Result<String, TestError> {
        let state: Option<String> =
            sqlx::query_scalar("SELECT state FROM erasure_operations WHERE subject_hash = ANY($1)")
                .bind(self.store.subject_hashes(&self.subject).await?)
                .fetch_optional(&self.pool)
                .await?;
        Ok(state.unwrap_or_else(|| "none".into()))
    }

    async fn job(&self) -> Result<String, TestError> {
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM job_outbox WHERE payload->>'subject' = $1")
                .bind(&self.subject)
                .fetch_optional(&self.pool)
                .await?;
        Ok(match status.as_deref() {
            None if self.op().await? == "none" => "none".into(),
            None | Some("succeeded") => "done".into(),
            Some(status) => status.into(),
        })
    }

    async fn attempts(&self) -> Result<i32, TestError> {
        let attempts: Option<i32> =
            sqlx::query_scalar("SELECT attempts FROM job_outbox WHERE payload->>'subject' = $1")
                .bind(&self.subject)
                .fetch_optional(&self.pool)
                .await?;
        Ok(attempts.unwrap_or(0))
    }

    async fn rows(&self) -> Result<Vec<i32>, TestError> {
        Ok(sqlx::query_scalar(
            "SELECT DISTINCT tag FROM product_rows WHERE subject = $1 ORDER BY tag",
        )
        .bind(&self.subject)
        .fetch_all(&self.pool)
        .await?)
    }

    /// `OperationEnds` and `CompletedMeansErased` at the end of the run.
    async fn assert_terminal(&self) -> Result<(), TestError> {
        let op = self.op().await?;
        assert!(
            op == "completed" || op == "failed",
            "seed {}: operation ended {op}",
            self.seed
        );
        if op == "completed" {
            let erased = self.erased_at.ok_or("completed without a commit")?;
            assert_eq!(self.account(), "deleted", "seed {}", self.seed);
            assert!(
                self.rows().await?.iter().all(|tag| *tag > erased),
                "seed {}: a row from a fenced session survived",
                self.seed
            );
        }
        Ok(())
    }
}

async fn recv<T>(channel: &mut mpsc::UnboundedReceiver<T>) -> Result<T, TestError> {
    tokio::time::timeout(WAIT, channel.recv())
        .await?
        .ok_or_else(|| "a gated process went away".into())
}

fn send<T>(gate: oneshot::Sender<T>, value: T) -> Result<(), TestError> {
    gate.send(value)
        .map_err(|_| "a gated process went away".into())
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
