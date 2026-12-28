#![cfg(all(feature = "trace-validation", feature = "api-providers"))]
//! The ErasureSaga trace as production code emits it.
//!
//! Three processes share one Postgres: `api` runs `ErasureService::erase` and
//! guarded product writes, `worker` runs a `WorkerRunner` with
//! `IdentityDeletionHandler`, and `auth` logs sign-ins through
//! `SessionTrace::signed_in`. Each has its own store and trace, and the IdP is
//! a wiremock server behind the real `ClerkAccountDeleter`. Every line lands in
//! `baukit_trace_events`, ordered by `baukit_trace_seq`. The test reads the
//! table back and, with `BAUKIT_TRACE_DIR` set, writes
//! `ErasureSaga/saga_production.ndjson`, which `models/trace-check.sh` splits
//! per subject and checks against `ErasureSagaTrace.tla`.
//!
//! The two bugs of `ErasureSaga_current.cfg` run as copies of the old code
//! against the same spec and must be rejected at the line the test names:
//! F-40, a deleter that accepts any 404, and F-42, a request that checks the
//! fence with `reject_fenced_subject` and inserts in a later transaction.
#[path = "support/postgres_database.rs"]
mod postgres_database;

use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_auth::browser_session::SessionTrace;
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{
    AddressPolicy, AllowedEndpoint, EgressError, EgressOptions, EgressRequest, GuardedClient,
};
use baukit_erasure::{
    ApiDeletionConfig, ClerkAccountDeleter, ErasureError, ErasureService, ErasureTrace,
    IdentityAccountDeleter, IdentityDeletionError, IdentityDeletionHandler, IdentityRetention,
    PostgresErasureStore, ProductErasure,
    internals::{MissingUserDialect, body_says_missing, observe_deletion_status_with},
    kernel::deletion_status_outcome,
    reject_fenced_subject,
    test_support::started_hash_keys,
};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use baukit_trace::{SelectedTraceSink, TraceRun, database::database_trace_lines};
use jiff::Timestamp;
use postgres_database::database;
use reqwest::Method;
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "ErasureSaga";
const PROVIDER: &str = "clerk";
/// `MaxAttempts` in `ErasureSagaTrace.cfg`.
const MAX_ATTEMPTS: u32 = 2;
const INLINE_TIMEOUT: Duration = Duration::from_secs(10);
const SHORT_INLINE_TIMEOUT: Duration = Duration::from_millis(200);
const LATE: Duration = Duration::from_secs(1);
const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(20);
/// How long a write holds its transaction while the erase waits on the lock.
const HOLD: Duration = Duration::from_millis(200);

/// A sequence keeps its value when the refused transaction rolls back.
const REFUSE_FIRST_COMPLETION: &str = "
    CREATE SEQUENCE completions;
    CREATE FUNCTION refuse_first_completion() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        IF nextval('completions') = 1 THEN
            RAISE EXCEPTION 'completion refused';
        END IF;
        RETURN NEW;
    END;
    $$;
    CREATE TRIGGER refuse_first_completion BEFORE UPDATE ON erasure_operations
        FOR EACH ROW WHEN (NEW.state = 'completed') EXECUTE FUNCTION refuse_first_completion();
";

/// An IdP answer, as the provider sends it.
#[derive(Clone, Copy)]
enum Reply {
    Deleted,
    /// Deletes the account and answers after [`SHORT_INLINE_TIMEOUT`].
    DeletedTooLate,
    AlreadyGone,
    BareNotFound,
    Unavailable,
}

impl Reply {
    fn response(self) -> ResponseTemplate {
        match self {
            Self::Deleted => ResponseTemplate::new(204),
            Self::DeletedTooLate => {
                ResponseTemplate::new(204).set_delay(SHORT_INLINE_TIMEOUT + LATE)
            }
            Self::AlreadyGone => ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"errors": [{"code": "resource_not_found"}]})),
            Self::BareNotFound => ResponseTemplate::new(404),
            Self::Unavailable => ResponseTemplate::new(503),
        }
    }
}

/// Answers the deletes of `subject` in order, one per call.
async fn script(idp: &MockServer, subject: &str, replies: &[Reply]) {
    for reply in replies {
        Mock::given(method("DELETE"))
            .and(path(format!("/users/{subject}")))
            .respond_with(reply.response())
            .up_to_n_times(1)
            .expect(1)
            .mount(idp)
            .await;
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

/// F-40 as it was: the Clerk deleter, with every 404 accepted.
struct AnyNotFoundDeleter {
    client: GuardedClient,
    base: Url,
}

impl AnyNotFoundDeleter {
    fn new(idp: &MockServer) -> Result<Self, TestError> {
        let base = Url::parse(&idp.uri())?;
        let policy = AddressPolicy::OnlyEndpoint(AllowedEndpoint::from_url(&base)?);
        let options = EgressOptions::default().with_policy(policy);
        let client = GuardedClient::new("f40-copy", options)?;
        Ok(Self { client, base })
    }
}

fn accept_any_not_found(status: u16, _missing: bool) -> Result<(), IdentityDeletionError> {
    if status == 404 {
        return Ok(());
    }
    deletion_status_outcome(status, false)
}

impl IdentityAccountDeleter for AnyNotFoundDeleter {
    async fn delete_account(&self, subject: &str) -> Result<(), IdentityDeletionError> {
        let url = self
            .base
            .join(&format!("users/{subject}"))
            .map_err(|_| IdentityDeletionError::Permanent)?;
        let request = EgressRequest::new(Method::DELETE, url);
        let (status, body) = match self.client.execute(request).await {
            Ok(response) => (response.status(), Vec::new()),
            Err(EgressError::Status { status, body, .. }) => (
                status,
                body.map(|body| body.bytes().to_vec()).unwrap_or_default(),
            ),
            Err(_) => return Err(IdentityDeletionError::Retryable),
        };
        let missing = body_says_missing(MissingUserDialect::Clerk, &body);
        observe_deletion_status_with(status.as_u16(), missing, accept_any_not_found)
    }
}

/// One process: its store and the trace it writes under its name.
async fn process(pool: &PgPool, name: &str) -> Result<PostgresErasureStore, TestError> {
    let run = TraceRun::new(name, 0)?;
    let trace = ErasureTrace::from_sink(SelectedTraceSink::from_dir(
        Some(trace_root()?.as_os_str()),
        run,
    ));
    let keys = started_hash_keys(pool).await?;
    Ok(PostgresErasureStore::new(pool.clone(), keys).with_trace(trace))
}

/// The sinks only need a run to write database lines; nothing lands here.
fn trace_root() -> Result<PathBuf, TestError> {
    Ok(std::env::temp_dir().join("baukit-saga-production"))
}

struct Cluster {
    pool: PgPool,
    api: PostgresErasureStore,
    auth: SessionTrace,
    idp: MockServer,
}

impl Cluster {
    async fn start() -> Result<(Self, impl Sized, ShutdownToken), TestError> {
        let (container, pool, _) = database().await.map_err(|error| error.to_string())?;
        sqlx::raw_sql(
            "CREATE TABLE product_rows (subject text NOT NULL, written_at timestamptz NOT NULL)",
        )
        .execute(&pool)
        .await?;
        let idp = MockServer::start().await;
        let run = TraceRun::new("auth", 0)?;
        let sink = SelectedTraceSink::from_dir(Some(trace_root()?.as_os_str()), run);
        let auth = SessionTrace::disabled().with_subject_login_sink(sink, pool.clone());
        let runner = WorkerRunner::new(
            Arc::new(PostgresJobStore::new(pool.clone())),
            Arc::new(IdentityDeletionHandler::new(
                process(&pool, "worker").await?,
                PROVIDER.into(),
                clerk(&idp)?,
            )),
            WorkerConfig {
                concurrency: 2,
                poll_interval: Duration::from_millis(10),
                idle_poll_max: Duration::from_millis(20),
                retry_initial: Duration::from_millis(10),
                retry_max: Duration::from_millis(10),
                ..WorkerConfig::default()
            },
        )?;
        let shutdown = ShutdownToken::new(Duration::from_secs(1));
        let worker = tokio::spawn(runner.run(shutdown.clone()));
        let cluster = Self {
            api: process(&pool, "api").await?,
            pool,
            auth,
            idp,
        };
        Ok((cluster, (container, worker), shutdown))
    }

    fn service<D: IdentityAccountDeleter>(
        &self,
        deleter: D,
    ) -> Result<ErasureService<D>, TestError> {
        self.service_with_timeout(deleter, INLINE_TIMEOUT)
    }

    fn service_with_timeout<D: IdentityAccountDeleter>(
        &self,
        deleter: D,
        inline_timeout: Duration,
    ) -> Result<ErasureService<D>, TestError> {
        Ok(ErasureService::new(
            self.api.clone(),
            IdentityRetention::Delete {
                deleter,
                provider_id: PROVIDER.into(),
                inline_timeout,
                max_attempts: MAX_ATTEMPTS,
            },
        )?)
    }

    async fn login(&self, subject: &str) -> Result<Timestamp, TestError> {
        self.auth.signed_in(subject).await?;
        Ok(Timestamp::now())
    }

    async fn erase(&self, subject: &str, auth_time: Timestamp) -> Result<(), TestError> {
        let service = self.service(clerk(&self.idp)?)?;
        service
            .erase(
                subject,
                Some(auth_time),
                &format!("erase-key-{subject:0>16}"),
                &Rows,
            )
            .await?;
        Ok(())
    }

    /// A guarded product write. `false` when the fence rejected it.
    async fn write(&self, subject: &str, auth_time: Timestamp) -> Result<bool, TestError> {
        let mut transaction = match self.api.begin_guarded_write(subject, Some(auth_time)).await {
            Ok(transaction) => transaction,
            Err(ErasureError::ProfileErased) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        insert_row(&mut transaction, subject).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Waits until the subject's operation left `pending`.
    async fn settled(&self, subject: &str) -> Result<String, TestError> {
        let hash = self.api.subject_hashes(subject).await?;
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let state: Option<String> = sqlx::query_scalar(
                "SELECT state FROM erasure_operations WHERE subject_hash = ANY($1)",
            )
            .bind(&hash)
            .fetch_optional(&self.pool)
            .await?;
            let job: Option<String> = sqlx::query_scalar(
                "SELECT status FROM job_outbox WHERE payload->>'subject' = $1 AND status <> 'failed'",
            )
            .bind(subject)
            .fetch_optional(&self.pool)
            .await?;
            match state {
                Some(state) if state != "pending" && job.is_none() => return Ok(state),
                _ if tokio::time::Instant::now() > deadline => {
                    return Err(format!("{subject}: operation still {state:?}").into());
                }
                _ => tokio::time::sleep(POLL).await,
            }
        }
    }

    /// Every subject's lines in `seq` order.
    async fn lines(&self, subject: &str) -> Result<Vec<String>, TestError> {
        let mut lines = Vec::new();
        for line in database_trace_lines(&self.pool).await? {
            let event: Line = serde_json::from_str(&line)?;
            if event.model == MODEL && event.args.subject.as_deref() == Some(subject) {
                lines.push(line);
            }
        }
        Ok(lines)
    }
}

async fn insert_row(connection: &mut PgConnection, subject: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO product_rows (subject, written_at) VALUES ($1, now())")
        .bind(subject)
        .execute(connection)
        .await?;
    Ok(())
}

fn clerk(idp: &MockServer) -> Result<ClerkAccountDeleter, TestError> {
    Ok(ClerkAccountDeleter::new(ApiDeletionConfig {
        base_url: idp.uri(),
        api_key: LiveSecret::fixed(Secret::new("private-key".into())),
        allow_local_http: true,
    })?)
}

#[derive(Deserialize)]
struct Line {
    model: String,
    seq: u64,
    event: String,
    args: Args,
}

#[derive(Deserialize)]
struct Args {
    subject: Option<String>,
    answer: Option<String>,
}

fn events(lines: &[String]) -> Result<Vec<String>, TestError> {
    lines
        .iter()
        .map(|line| {
            let Line { event, args, .. } = serde_json::from_str(line)?;
            Ok(match args.answer {
                Some(answer) => format!("{event}({answer})"),
                None => event,
            })
        })
        .collect()
}

/// The 1-based line of the first `event`.
fn line_of(lines: &[String], event: &str) -> Result<usize, TestError> {
    let found = events(lines)?
        .iter()
        .position(|name| name == event)
        .ok_or_else(|| format!("no {event} in {lines:?}"))?;
    Ok(found + 1)
}

/// With `BAUKIT_TRACE_DIR` set, writes `ErasureSaga/<name>.ndjson` for
/// `models/trace-check.sh`.
fn export(name: &str, lines: &[String]) -> Result<(), TestError> {
    let Some(dir) = std::env::var_os("BAUKIT_TRACE_DIR").filter(|dir| !dir.is_empty()) else {
        return Ok(());
    };
    let dir = PathBuf::from(dir).join(MODEL);
    std::fs::create_dir_all(&dir)?;
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(dir.join(format!("{name}.ndjson")), text)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn production_emission_follows_the_model_and_rejects_the_old_bugs() -> Result<(), TestError> {
    let (cluster, _running, shutdown) = Cluster::start().await?;
    let result = run_scenarios(&cluster).await;
    shutdown.trigger();
    // The mock server verifies its expectations on drop, which would hide the error.
    if let Err(error) = &result {
        eprintln!("scenario failed: {error}");
    }
    result?;
    cluster.idp.verify().await;
    Ok(())
}

async fn run_scenarios(cluster: &Cluster) -> Result<(), TestError> {
    let mut accepted = Vec::new();
    accepted.extend(inline_deletes_and_fences_later_writes(cluster).await?);
    accepted.extend(worker_retries_an_unavailable_provider(cluster).await?);
    accepted.extend(bare_not_found_fails_the_operation(cluster).await?);
    accepted.extend(erase_waits_for_a_write_holding_the_lock(cluster).await?);
    accepted.extend(inline_answer_comes_after_the_timeout(cluster).await?);
    accepted.extend(inline_completion_is_refused(cluster).await?);
    let mut ordered = Vec::new();
    for line in accepted {
        let seq = serde_json::from_str::<Line>(&line)?.seq;
        ordered.push((seq, line));
    }
    ordered.sort_by_key(|(seq, _)| *seq);
    let accepted: Vec<String> = ordered.into_iter().map(|(_, line)| line).collect();
    export("saga_production", &accepted)?;
    old_deleter_accepting_any_not_found(cluster).await?;
    old_lock_free_request(cluster).await?;
    Ok(())
}

async fn inline_deletes_and_fences_later_writes(
    cluster: &Cluster,
) -> Result<Vec<String>, TestError> {
    let subject = "user_inline";
    script(&cluster.idp, subject, &[Reply::Deleted]).await;
    let auth_time = cluster.login(subject).await?;
    assert!(cluster.write(subject, auth_time).await?);
    cluster.erase(subject, auth_time).await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    assert!(!cluster.write(subject, auth_time).await?);
    let lines = cluster.lines(subject).await?;
    assert_eq!(
        events(&lines)?,
        [
            "Login",
            "RequestGuarded",
            "EraseLock",
            "EraseProduct",
            "EraseCommit",
            "Inline(ok)",
            "RequestRejected"
        ]
    );
    Ok(lines)
}

/// The provider is down for the inline attempt and the first claim.
async fn worker_retries_an_unavailable_provider(
    cluster: &Cluster,
) -> Result<Vec<String>, TestError> {
    let subject = "user_retry";
    script(
        &cluster.idp,
        subject,
        &[Reply::Unavailable, Reply::Unavailable, Reply::Deleted],
    )
    .await;
    let auth_time = cluster.login(subject).await?;
    cluster.erase(subject, auth_time).await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    let lines = cluster.lines(subject).await?;
    assert_eq!(
        events(&lines)?,
        [
            "Login",
            "EraseLock",
            "EraseProduct",
            "EraseCommit",
            "Inline(retryable)",
            "Claim",
            "WorkerDelete(retryable)",
            "Claim",
            "WorkerDelete(ok)"
        ]
    );
    Ok(lines)
}

async fn bare_not_found_fails_the_operation(cluster: &Cluster) -> Result<Vec<String>, TestError> {
    let subject = "user_not_found";
    script(
        &cluster.idp,
        subject,
        &[Reply::BareNotFound, Reply::BareNotFound],
    )
    .await;
    let auth_time = cluster.login(subject).await?;
    cluster.erase(subject, auth_time).await?;
    assert_eq!(cluster.settled(subject).await?, "failed");
    let lines = cluster.lines(subject).await?;
    assert_eq!(
        events(&lines)?,
        [
            "Login",
            "EraseLock",
            "EraseProduct",
            "EraseCommit",
            "Inline(404other)",
            "Claim",
            "WorkerDelete(404other)"
        ]
    );
    Ok(lines)
}

async fn erase_waits_for_a_write_holding_the_lock(
    cluster: &Cluster,
) -> Result<Vec<String>, TestError> {
    let subject = "user_concurrent";
    script(&cluster.idp, subject, &[Reply::Deleted]).await;
    let auth_time = cluster.login(subject).await?;
    let mut write = cluster
        .api
        .begin_guarded_write(subject, Some(auth_time))
        .await?;
    let service = cluster.service(clerk(&cluster.idp)?)?;
    let erase = tokio::spawn(async move {
        service
            .erase(subject, Some(auth_time), "erase-key-user_concurrent", &Rows)
            .await
    });
    tokio::time::sleep(HOLD).await;
    insert_row(&mut write, subject).await?;
    write.commit().await?;
    erase.await??;
    assert_eq!(cluster.settled(subject).await?, "completed");
    let survivors: i64 = sqlx::query_scalar("SELECT count(*) FROM product_rows WHERE subject = $1")
        .bind(subject)
        .fetch_one(&cluster.pool)
        .await?;
    assert_eq!(
        survivors, 0,
        "the erase deletes the row the write committed first"
    );
    let lines = cluster.lines(subject).await?;
    assert_eq!(
        events(&lines)?,
        [
            "Login",
            "RequestGuarded",
            "EraseLock",
            "EraseProduct",
            "EraseCommit",
            "Inline(ok)"
        ]
    );
    Ok(lines)
}

const fn deleted_without_receipt(inline: &'static str) -> [&'static str; 7] {
    [
        "Login",
        "EraseLock",
        "EraseProduct",
        "EraseCommit",
        inline,
        "Claim",
        "WorkerDelete(404missing)",
    ]
}

/// The provider deletes the account, but nobody hears of it before the worker asks again.
async fn inline_answer_comes_after_the_timeout(
    cluster: &Cluster,
) -> Result<Vec<String>, TestError> {
    let subject = "user_late";
    let replies = [Reply::DeletedTooLate, Reply::AlreadyGone];
    script(&cluster.idp, subject, &replies).await;
    let auth_time = cluster.login(subject).await?;
    cluster
        .service_with_timeout(clerk(&cluster.idp)?, SHORT_INLINE_TIMEOUT)?
        .erase(subject, Some(auth_time), "erase-key-user_late-0001", &Rows)
        .await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    let lines = cluster.lines(subject).await?;
    assert_eq!(
        events(&lines)?,
        deleted_without_receipt("Inline(retryable)")
    );
    Ok(lines)
}

/// The provider deletes the account and the transaction that would complete the operation fails.
async fn inline_completion_is_refused(cluster: &Cluster) -> Result<Vec<String>, TestError> {
    let subject = "user_refused";
    let replies = [Reply::Deleted, Reply::AlreadyGone];
    script(&cluster.idp, subject, &replies).await;
    let auth_time = cluster.login(subject).await?;
    sqlx::raw_sql(REFUSE_FIRST_COMPLETION)
        .execute(&cluster.pool)
        .await?;
    cluster.erase(subject, auth_time).await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    sqlx::raw_sql("DROP TRIGGER refuse_first_completion ON erasure_operations")
        .execute(&cluster.pool)
        .await?;
    let lines = cluster.lines(subject).await?;
    assert_eq!(events(&lines)?, deleted_without_receipt("Inline(ok)"));
    Ok(lines)
}

/// F-40: the inline attempt takes a bare 404 for success and completes.
async fn old_deleter_accepting_any_not_found(cluster: &Cluster) -> Result<(), TestError> {
    let subject = "user_f40";
    script(&cluster.idp, subject, &[Reply::BareNotFound]).await;
    let auth_time = cluster.login(subject).await?;
    cluster
        .service(AnyNotFoundDeleter::new(&cluster.idp)?)?
        .erase(subject, Some(auth_time), "erase-key-user_f40-0001", &Rows)
        .await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    let lines = cluster.lines(subject).await?;
    let rejected = line_of(&lines, "Inline(404other)")?;
    export(
        &format!("saga_production_f40_rejected_at_{rejected}"),
        &lines,
    )
}

/// F-42: the request passes the lock-free check before the erase commits its
/// fence, then inserts in a transaction of its own.
async fn old_lock_free_request(cluster: &Cluster) -> Result<(), TestError> {
    let subject = "user_f42";
    script(&cluster.idp, subject, &[Reply::Deleted]).await;
    let auth_time = cluster.login(subject).await?;
    reject_fenced_subject(&cluster.api, subject, Some(auth_time)).await?;
    cluster.erase(subject, auth_time).await?;
    let mut late = cluster.pool.begin().await?;
    insert_row(&mut late, subject).await?;
    cluster
        .api
        .trace_request_guarded(&mut late, subject)
        .await?;
    late.commit().await?;
    assert_eq!(cluster.settled(subject).await?, "completed");
    let lines = cluster.lines(subject).await?;
    let rejected = line_of(&lines, "RequestGuarded")?;
    export(
        &format!("saga_production_f42_rejected_at_{rejected}"),
        &lines,
    )
}

const REJECT_INLINE_LINES: &str = "
    CREATE FUNCTION reject_line() RETURNS trigger LANGUAGE plpgsql AS
        $$ BEGIN PERFORM 'a private note'::text::uuid; RETURN NEW; END $$;
    CREATE TRIGGER reject_line BEFORE INSERT ON baukit_trace_events
        FOR EACH ROW WHEN (NEW.line LIKE '%\"Inline\"%') EXECUTE FUNCTION reject_line();
";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_lost_inline_line_logs_its_cause_once_and_no_value_of_a_row() -> Result<(), TestError> {
    let (_container, pool, _) = database().await.map_err(|error| error.to_string())?;
    sqlx::raw_sql(
        "CREATE TABLE product_rows (subject text NOT NULL, written_at timestamptz NOT NULL)",
    )
    .execute(&pool)
    .await?;
    let api = process(&pool, "api").await?;
    api.begin_guarded_write("bob", None)
        .await?
        .rollback()
        .await?;
    sqlx::raw_sql(REJECT_INLINE_LINES).execute(&pool).await?;
    let idp = MockServer::start().await;
    script(&idp, "alice", &[Reply::Unavailable]).await;
    let service = ErasureService::new(
        api,
        IdentityRetention::Delete {
            deleter: clerk(&idp)?,
            provider_id: PROVIDER.into(),
            inline_timeout: INLINE_TIMEOUT,
            max_attempts: MAX_ATTEMPTS,
        },
    )?;
    let capture = baukit_test::TraceCapture::install();

    service
        .erase("alice", None, "lost-inline-line-01", &Rows)
        .await?;

    let lines: Vec<String> = capture
        .log_lines()
        .iter()
        .map(ToString::to_string)
        .collect();
    let causes: Vec<_> = lines
        .iter()
        .filter(|line| line.contains("SQLSTATE 22P02"))
        .collect();
    assert_eq!(causes.len(), 1, "{lines:#?}");
    assert!(causes[0].contains("inline identity deletion trace line failed"));
    assert!(
        lines.iter().all(|line| !line.contains("a private note")),
        "{lines:#?}"
    );
    Ok(())
}
