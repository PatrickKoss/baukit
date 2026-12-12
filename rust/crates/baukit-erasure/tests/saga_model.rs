#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! ErasureSaga as a proptest state machine on PostgreSQL.
//!
//! One subject per case. The steps run one at a time: a login, a guarded
//! product write, the erase request with its inline identity attempt, and a
//! worker attempt by a `WorkerRunner` with `IdentityDeletionHandler`. The IdP
//! answers each DELETE as the transition says: ok (or the missing-user 404
//! once the account is gone), a bare 404, or a retryable 503, classified by
//! the production kernel. A reference model predicts whether each write is
//! admitted, and after each step the operation state, the job, the account and
//! the subject's product rows. A failure shrinks to the shortest diverging
//! sequence.
//!
//! The production code logs every step into `baukit_trace_events`. With
//! `BAUKIT_TRACE_DIR` set, each case
//! writes its subject's lines to `ErasureSaga/saga_model-<case>.ndjson` for
//! `models/trace-check.sh`.
#[path = "support/postgres_database.rs"]
mod postgres_database;

use std::{cell::Cell, error::Error, sync::Arc, time::Duration};

use baukit_erasure::{
    ErasureError, ErasureService, IdentityAccountDeleter, IdentityDeletionError,
    IdentityDeletionHandler, IdentityRetention, PostgresErasureStore, ProductErasure,
    internals::observe_deletion_status_with, kernel::deletion_status_outcome,
};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use jiff::Timestamp;
use postgres_database::database;
use proptest::{
    prelude::*,
    test_runner::{Config, TestCaseError, TestError as RunError, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};

type TestError = Box<dyn Error + Send + Sync>;

const PROVIDER: &str = "test";
const MAX_ATTEMPTS: u32 = 2;
const STEPS: usize = 16;
const CASES: u32 = 16;
const INLINE_TIMEOUT: Duration = Duration::from_secs(30);
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(5);

/// What the transition tells the IdP to answer.
#[derive(Clone, Copy, Debug)]
enum Answer {
    /// 204 while the account exists, the missing-user 404 after.
    Present,
    BareNotFound,
    Unavailable,
}

impl Answer {
    /// The HTTP status and missing-user body the IdP sends.
    const fn reply(self, exists: bool) -> (u16, bool) {
        match self {
            Self::Present if exists => (204, false),
            Self::Present => (404, true),
            Self::BareNotFound => (404, false),
            Self::Unavailable => (503, false),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Transition {
    Login,
    Write,
    Erase(Answer),
    Worker(Answer),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    None,
    Pending,
    Completed,
    Failed,
}

impl Operation {
    const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// The job as the worker sees it: waiting for a claim, done, or failed.
    const fn job(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Completed => "done",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug)]
struct Model {
    fenced: bool,
    login_after_fence: bool,
    operation: Operation,
    attempts: u32,
    account: bool,
    rows: usize,
    admitted: Option<bool>,
}

impl Model {
    fn settle(&mut self, answer: Answer, worker: bool) {
        let (status, missing) = answer.reply(self.account);
        match deletion_status_outcome(status, missing) {
            Ok(()) => {
                self.account = self.account && status == 404;
                self.operation = Operation::Completed;
            }
            Err(IdentityDeletionError::Retryable) if self.attempts < MAX_ATTEMPTS => {}
            Err(_) if worker => self.operation = Operation::Failed,
            Err(_) => {}
        }
    }
}

struct Saga;

impl ReferenceStateMachine for Saga {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model {
            fenced: false,
            login_after_fence: false,
            operation: Operation::None,
            attempts: 0,
            account: true,
            rows: 0,
            admitted: None,
        })
        .boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        let answer = prop_oneof![
            3 => Just(Answer::Present),
            1 => Just(Answer::BareNotFound),
            2 => Just(Answer::Unavailable),
        ];
        prop_oneof![
            1 => Just(Transition::Login),
            2 => Just(Transition::Write),
            1 => answer.clone().prop_map(Transition::Erase),
            2 => answer.prop_map(Transition::Worker),
        ]
        .boxed()
    }

    fn preconditions(model: &Model, transition: &Transition) -> bool {
        match transition {
            Transition::Login | Transition::Write => true,
            Transition::Erase(_) => model.operation == Operation::None,
            Transition::Worker(_) => model.operation == Operation::Pending,
        }
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        model.admitted = None;
        match *transition {
            Transition::Login => model.login_after_fence = model.fenced,
            Transition::Write => {
                let rejected = model.fenced
                    && (!model.login_after_fence || model.operation != Operation::Completed);
                if !rejected {
                    model.rows += 1;
                }
                model.admitted = Some(!rejected);
            }
            Transition::Erase(answer) => {
                model.fenced = true;
                model.login_after_fence = false;
                model.rows = 0;
                model.operation = Operation::Pending;
                model.settle(answer, false);
            }
            Transition::Worker(answer) => {
                model.attempts += 1;
                model.settle(answer, true);
            }
        }
        model
    }
}

/// An IdP whose every DELETE waits for the driver's answer.
#[derive(Clone)]
struct ScriptedIdp {
    calls: mpsc::UnboundedSender<(String, oneshot::Sender<(u16, bool)>)>,
}

impl IdentityAccountDeleter for ScriptedIdp {
    async fn delete_account(&self, subject: &str) -> Result<(), IdentityDeletionError> {
        let (reply, answer) = oneshot::channel();
        self.calls
            .send((subject.to_owned(), reply))
            .map_err(|_| IdentityDeletionError::Retryable)?;
        let (status, missing) = answer.await.map_err(|_| IdentityDeletionError::Retryable)?;
        observe_deletion_status_with(status, missing, deletion_status_outcome)
    }
}

struct Rows;

impl ProductErasure for Rows {
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        sqlx::query("DELETE FROM product_rows WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
}

#[test]
#[ignore = "requires Docker; mandatory in the full local gate"]
fn erasure_saga_matches_the_model() -> Result<(), TestError> {
    let runtime = tokio::runtime::Runtime::new()?;
    let _context = runtime.enter();
    let (container, pool, _) = runtime
        .block_on(database())
        .map_err(|error| error.to_string())?;
    runtime.block_on(
        sqlx::raw_sql("CREATE TABLE product_rows (subject text NOT NULL)").execute(&pool),
    )?;
    let case = Cell::new(0_u64);
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        failure_persistence: None,
        ..Config::default()
    });
    let outcome = runner.run(
        &Saga::sequential_strategy(1..=STEPS),
        |(model, transitions, seen)| {
            case.set(case.get() + 1);
            runtime.block_on(run_case(&pool, case.get(), model, &transitions, seen))
        },
    );
    drop(container);
    match outcome {
        Ok(()) => Ok(()),
        Err(RunError::Fail(reason, (_, transitions, _))) => {
            Err(format!("{reason}\nminimal sequence: {transitions:?}").into())
        }
        Err(error) => Err(error.to_string().into()),
    }
}

async fn run_case(
    pool: &PgPool,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
) -> Result<(), TestCaseError> {
    let (mut subject, shutdown, worker) = Subject::start(pool, case).await.map_err(fail)?;
    let mut result = Ok(());
    for (step, transition) in transitions.iter().enumerate() {
        if let Some(seen) = &seen {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let exists = model.account;
        model = Saga::apply(model, transition);
        if let Err(error) = subject.step(*transition, exists, &model).await {
            result = Err(fail(format!("step {step} {transition:?}: {error}")));
            break;
        }
    }
    drop(subject.worker_calls);
    shutdown.trigger();
    let stopped = worker.await.map_err(fail)?;
    stopped.map_err(fail)?;
    sqlx::query("DELETE FROM job_outbox")
        .execute(pool)
        .await
        .map_err(fail)?;
    traces::export(pool, case, &subject.name)
        .await
        .map_err(fail)?;
    result
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

type WorkerTask = tokio::task::JoinHandle<Result<(), baukit_jobs::RunnerError>>;

struct Subject {
    name: String,
    pool: PgPool,
    store: PostgresErasureStore,
    service: ErasureService<ScriptedIdp>,
    inline_calls: mpsc::UnboundedReceiver<(String, oneshot::Sender<(u16, bool)>)>,
    worker_calls: mpsc::UnboundedReceiver<(String, oneshot::Sender<(u16, bool)>)>,
    auth: baukit_auth::browser_session::SessionTrace,
    auth_time: Timestamp,
}

impl Subject {
    async fn start(
        pool: &PgPool,
        case: u64,
    ) -> Result<(Self, ShutdownToken, WorkerTask), TestError> {
        let name = format!("model-{case}");
        let (inline_tx, inline_calls) = mpsc::unbounded_channel();
        let (worker_tx, worker_calls) = mpsc::unbounded_channel();
        let store = traces::store(pool, "api", case)?;
        let service = ErasureService::new(
            store.clone(),
            IdentityRetention::Delete {
                deleter: ScriptedIdp { calls: inline_tx },
                provider_id: PROVIDER.into(),
                inline_timeout: INLINE_TIMEOUT,
                max_attempts: MAX_ATTEMPTS,
            },
        )?;
        let runner = WorkerRunner::new(
            Arc::new(PostgresJobStore::new(pool.clone())),
            Arc::new(IdentityDeletionHandler::new(
                traces::store(pool, "worker", case)?,
                PROVIDER.into(),
                ScriptedIdp { calls: worker_tx },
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
        let auth = traces::logins(pool, case)?;
        let mut subject = Self {
            name,
            pool: pool.clone(),
            store,
            service,
            inline_calls,
            worker_calls,
            auth,
            auth_time: Timestamp::now(),
        };
        subject.login().await?;
        Ok((subject, shutdown, worker))
    }

    async fn step(
        &mut self,
        transition: Transition,
        exists: bool,
        model: &Model,
    ) -> Result<(), TestError> {
        let admitted = match transition {
            Transition::Login => {
                self.login().await?;
                None
            }
            Transition::Write => Some(self.write().await?),
            Transition::Erase(answer) => {
                self.erase(answer, model).await?;
                None
            }
            Transition::Worker(answer) => {
                self.worker(answer, exists, model).await?;
                None
            }
        };
        if admitted != model.admitted {
            return Err(format!("admitted {admitted:?}, model {:?}", model.admitted).into());
        }
        self.check(model).await
    }

    async fn login(&mut self) -> Result<(), TestError> {
        self.auth.signed_in(&self.name).await?;
        self.auth_time = Timestamp::now();
        Ok(())
    }

    async fn write(&self) -> Result<bool, TestError> {
        let mut transaction = match self
            .store
            .begin_guarded_write(&self.name, Some(self.auth_time))
            .await
        {
            Ok(transaction) => transaction,
            Err(ErasureError::ProfileErased) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        sqlx::query("INSERT INTO product_rows (subject) VALUES ($1)")
            .bind(&self.name)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn erase(&mut self, answer: Answer, model: &Model) -> Result<(), TestError> {
        let key = format!("model-key-{:0>16}", self.name);
        let erase = self
            .service
            .erase(&self.name, Some(self.auth_time), &key, &Rows);
        let inline = async {
            let reply = answered(&mut self.inline_calls, &self.name).await?;
            reply
                .send(answer.reply(true))
                .map_err(|_| "the inline attempt went away")?;
            Ok::<_, TestError>(())
        };
        let (erased, answered) = tokio::join!(erase, inline);
        erased?;
        answered?;
        self.settled(model).await
    }

    async fn worker(
        &mut self,
        answer: Answer,
        exists: bool,
        model: &Model,
    ) -> Result<(), TestError> {
        let reply = answered(&mut self.worker_calls, &self.name).await?;
        reply
            .send(answer.reply(exists))
            .map_err(|_| "the worker attempt went away")?;
        self.settled(model).await
    }

    /// Waits until the job is where the model says and no claim is in flight for the step.
    async fn settled(&self, model: &Model) -> Result<(), TestError> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let (operation, job, attempts) = self.status().await?;
            let waiting = job == "pending" || job == "running";
            let claimed = attempts > i64::from(model.attempts);
            if operation == model.operation.name()
                && (job == model.operation.job()
                    || (waiting && model.operation == Operation::Pending))
                && (!waiting || job == "pending" || claimed)
            {
                return Ok(());
            }
            if tokio::time::Instant::now() > deadline {
                return Err(format!(
                    "operation {operation}, job {job}, attempts {attempts}; model {model:?}"
                )
                .into());
            }
            tokio::time::sleep(POLL).await;
        }
    }

    async fn status(&self) -> Result<(String, String, i64), TestError> {
        let operation: Option<String> =
            sqlx::query_scalar("SELECT state FROM erasure_operations WHERE subject_hash = $1")
                .bind(self.store.subject_hash(&self.name))
                .fetch_optional(&self.pool)
                .await?;
        let job: Option<(String, i32)> = sqlx::query_as(
            "SELECT status, attempts FROM job_outbox WHERE payload->>'subject' = $1",
        )
        .bind(&self.name)
        .fetch_optional(&self.pool)
        .await?;
        let operation = operation.unwrap_or_else(|| "none".into());
        let (job, attempts) = match job {
            None if operation == "none" => ("none".to_owned(), 0),
            None => ("done".to_owned(), 0),
            Some((status, attempts)) if status == "succeeded" => ("done".to_owned(), attempts),
            Some((status, attempts)) => (status, attempts),
        };
        Ok((operation, job, i64::from(attempts)))
    }

    /// The operation, the account and the subject's rows must match the model.
    async fn check(&self, model: &Model) -> Result<(), TestError> {
        let (operation, _, _) = self.status().await?;
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM product_rows WHERE subject = $1")
            .bind(&self.name)
            .fetch_one(&self.pool)
            .await?;
        let found = (operation.as_str(), usize::try_from(rows)?);
        let expected = (model.operation.name(), model.rows);
        if found != expected {
            return Err(format!("operation and rows {found:?}, model {expected:?}").into());
        }
        Ok(())
    }
}

/// The next IdP call, which must be for `subject`.
async fn answered(
    calls: &mut mpsc::UnboundedReceiver<(String, oneshot::Sender<(u16, bool)>)>,
    subject: &str,
) -> Result<oneshot::Sender<(u16, bool)>, TestError> {
    let (called, reply) = tokio::time::timeout(WAIT, calls.recv())
        .await?
        .ok_or("the IdP caller went away")?;
    if called != subject {
        return Err(format!("the IdP got a call for {called}, expected {subject}").into());
    }
    Ok(reply)
}

mod traces {
    use super::{PgPool, PostgresErasureStore, TestError};
    use baukit_auth::browser_session::SessionTrace;
    use baukit_config::Secret;
    use baukit_erasure::ErasureTrace;
    use baukit_trace::{SelectedTraceSink, TraceRun, database::database_trace_lines};

    const HASH_KEY: &str = "test-key-with-at-least-32-bytes-of-entropy";

    fn root() -> std::path::PathBuf {
        std::env::temp_dir().join("baukit-saga-model")
    }

    fn sink(name: &str, case: u64) -> Result<SelectedTraceSink, TestError> {
        let run = TraceRun::new(&format!("saga_model_{name}"), case)?;
        Ok(SelectedTraceSink::from_dir(Some(root().as_os_str()), run))
    }

    /// One process's store, logging its lines into `baukit_trace_events`.
    pub(super) fn store(
        pool: &PgPool,
        name: &str,
        case: u64,
    ) -> Result<PostgresErasureStore, TestError> {
        let trace = ErasureTrace::from_sink(sink(name, case)?);
        Ok(
            PostgresErasureStore::new(pool.clone(), Secret::new(HASH_KEY.into()))?
                .with_trace(trace),
        )
    }

    /// Logs each sign-in's `Login` into `baukit_trace_events`.
    pub(super) fn logins(pool: &PgPool, case: u64) -> Result<SessionTrace, TestError> {
        Ok(SessionTrace::disabled().with_subject_login_sink(sink("auth", case)?, pool.clone()))
    }

    /// With `BAUKIT_TRACE_DIR` set, writes the subject's lines in `seq` order.
    pub(super) async fn export(pool: &PgPool, case: u64, subject: &str) -> Result<(), TestError> {
        let Some(dir) = std::env::var_os("BAUKIT_TRACE_DIR").filter(|dir| !dir.is_empty()) else {
            return Ok(());
        };
        let mut text = String::new();
        for line in database_trace_lines(pool).await? {
            let value: serde_json::Value = serde_json::from_str(&line)?;
            if value["model"] == "ErasureSaga" && value["args"]["subject"] == subject {
                text.push_str(&line);
                text.push('\n');
            }
        }
        let dir = std::path::PathBuf::from(dir).join("ErasureSaga");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("saga_model-{case}.ndjson")), text)?;
        Ok(())
    }
}
