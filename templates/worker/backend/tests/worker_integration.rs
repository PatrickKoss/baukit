{% if context.auth_enabled %}use baukit_audit::Via;
{% endif %}use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

{% if context.auth_enabled %}use baukit_erasure::{
    ErasureService, ErasureState, IdentityDeletionError, IdentityRetention, PostgresErasureStore,
};
{% endif %}use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler, JobLease, JobStore as _, NewJob,
    PostgresJobStore, WorkerConfig, WorkerRunner,
};
use baukit_ops::{ExemplarStore, TrafficGate};
use baukit_runtime::ShutdownToken;

use crate::support::{
    database,{% if context.auth_enabled %} sessions,{% endif %}
    telemetry::{prometheus_handle, service_info},
};

use {{ context.app_crate }}_bin::worker_operations_router;
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_ports::ITEM_CREATED_JOB_TYPE;
use {{ context.app_crate }}_ports::ItemRepository as _;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::{ItemCreatedJob, Requester};
{% endif %}use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_worker::DemoJobHandler;

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for durable worker verification"]
async fn durable_outbox_runs_the_generated_demo_handler() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let service = ItemService::new(
        Arc::new(PostgresItemRepository::new(pool.clone())),
        SystemClock,
        OsSecretRng,
    );
{% if context.auth_enabled %}    let item = sessions::system_writes(service.create(
        &sessions::caller(),
        "worker-owner",
        "worker fixture".to_owned(),
    ))
    .await?;
{% else %}    let item = service
        .create("worker-owner", "worker fixture".to_owned())
        .await?;
{% endif %}    let (job_id, status, payload): (uuid::Uuid, String, serde_json::Value) =
        sqlx::query_as("SELECT id, status, payload FROM job_outbox WHERE payload->>'item_id' = $1")
            .bind(item.id.to_string())
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "pending");
    assert_eq!(payload["item_id"], item.id.to_string());

{% if context.auth_enabled %}    let (fake, erasure, operation) = pending_erasure(&pool).await?;

{% endif %}    let prometheus = prometheus_handle()?;
    let runner = demo_runner(&pool)?;
    runner.ready().await?;
    let (ops, readiness) = worker_operations_router(
        runner.clone(),
        service_info().telemetry_identity().clone(),
        prometheus.clone(),
        ExemplarStore::new(&[]),
        TrafficGate::new(),
    )?;
    baukit_test::assert_ops_router_conformance(&ops, &readiness).await;
    baukit_test::assert_metrics_conformance_with_options(
        prometheus.render(),
        baukit_test::MetricsConformanceOptions::new().require_worker_metrics(),
    );

    run_until_succeeded(runner, &pool, job_id).await?;

    let status: String = sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
        .bind(job_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "succeeded");
{% if context.auth_enabled %}    assert_eq!(fake.calls(), ["worker-erasure-subject"]);
    let identity_status: String = sqlx::query_scalar(
        "SELECT status FROM job_outbox WHERE job_type = 'identity.account.delete'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(identity_status, "pending");
    assert_eq!(
        erasure
            .store()
            .status("worker-erasure-subject", operation.operation_id)
            .await?
            .ok_or("erasure operation missing")?
            .status,
        ErasureState::Pending
    );
{% endif %}    pool.close().await;
    drop(fixture);
    Ok(())
}
{% if context.auth_enabled %}
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for durable worker verification"]
async fn retention_job_purges_expired_browser_sessions() -> Result<(), Box<dyn Error>> {
    use {{ context.app_crate }}_worker::WorkerJobHandler;

    let (fixture, pool) = database::start().await?;
    let now = jiff::Timestamp::now();
    let three_days = jiff::SignedDuration::from_hours(72);
    insert_data_key(&pool).await?;
    insert_browser_session(&pool, "expired", now - three_days).await?;
    insert_browser_session(&pool, "active", now + three_days).await?;

    let handler = Arc::new(WorkerJobHandler::new(
        {{ context.app_crate }}_bin::maintenance(&pool),
        PostgresJobStore::new(pool.clone()),
    )?);
    let job_id = handler.maintenance().enqueue_initial(now).await?.job.id;
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool.clone())),
        handler,
        WorkerConfig {
            worker_id: "retention-worker-test".to_owned(),
            concurrency: 1,
            poll_interval: Duration::from_millis(10),
            ..WorkerConfig::default()
        },
    )?;
    run_until_succeeded(runner, &pool, job_id).await?;

    let subjects: Vec<String> =
        sqlx::query_scalar("SELECT subject FROM baukit_auth_browser_sessions ORDER BY subject")
            .fetch_all(&pool)
            .await?;
    assert_eq!(subjects, ["active"]);
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn insert_data_key(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ('browser_sessions', now());
         INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at)
         VALUES ('browser_sessions', 1, 'active', decode(repeat('00', 60), 'hex'), now());",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_browser_session(
    pool: &sqlx::PgPool,
    subject: &str,
    expires_at: jiff::Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO baukit_auth_browser_sessions (
             id, secret_hash, family_id, subject, ring, key_version, record_id, refresh_token,
             created_at, last_used_at, idle_expires_at, absolute_expires_at
         ) VALUES ($1, $2, $3, $4, 'browser_sessions', 1, $1, $5, now(), now(), $6, $6)",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(vec![0_u8; 32])
    .bind(uuid::Uuid::new_v4())
    .bind(subject)
    .bind(vec![0_u8; 16])
    .bind(jiff_sqlx::Timestamp::from(expires_at))
    .execute(pool)
    .await?;
    Ok(())
}
{% endif %}{% if context.auth_enabled %}
async fn pending_erasure(
    pool: &sqlx::PgPool,
) -> Result<
    (
        Arc<baukit_test::FakeIdentityAccountDeleter>,
        ErasureService<Arc<baukit_test::FakeIdentityAccountDeleter>>,
        baukit_erasure::ErasureOutcome,
    ),
    Box<dyn Error>,
> {
    let fake = Arc::new(baukit_test::FakeIdentityAccountDeleter::default());
    fake.push_outcome(Err(IdentityDeletionError::Retryable));
    let erasure = ErasureService::new(
        PostgresErasureStore::new(
            pool.clone(),
            baukit_erasure::test_support::started_hash_keys(pool).await?,
        ),
        IdentityRetention::Delete {
            deleter: Arc::<baukit_test::FakeIdentityAccountDeleter>::clone(&fake),
            provider_id: "keycloak".into(),
            inline_timeout: Duration::from_secs(1),
            max_attempts: 3,
        },
    )?;
    let operation = erasure
        .erase(
            "worker-erasure-subject",
            None,
            "worker-erasure-key-001",
            &{{ context.app_crate }}_bin::profile_erasure(pool.clone())?,
        )
        .await?;
    assert_eq!(operation.status, ErasureState::Pending);
    Ok((fake, erasure, operation))
}
{% endif %}
const BLOCKING_JOB_TYPE: &str = "test.blocking";

/// Blocks every attempt until the test releases it and records overlapping runs.
struct BlockingHandler {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    running: AtomicUsize,
    max_running: AtomicUsize,
    attempts: AtomicUsize,
}

impl BlockingHandler {
    fn new() -> Self {
        Self {
            started: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
            running: AtomicUsize::new(0),
            max_running: AtomicUsize::new(0),
            attempts: AtomicUsize::new(0),
        }
    }
}

impl JobHandler for BlockingHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &[BLOCKING_JOB_TYPE]
    }

    async fn handle(
        &self,
        _job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_running.fetch_max(running, Ordering::SeqCst);
        let _guard = RunningGuard(&self.running);
        self.started.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

/// The runner drops the handler of an attempt that lost its lease.
struct RunningGuard<'a>(&'a AtomicUsize);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; pauses PostgreSQL while a job runs"]
async fn a_postgres_pause_mid_job_neither_loses_nor_doubles_the_job() -> Result<(), Box<dyn Error>>
{
    // Pauses the server, so it cannot share one.
    let fixture = database::options()?.with_own_container().start().await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect(database::app_url(&fixture)?)
        .await?;
    let store = PostgresJobStore::new(pool.clone());
    let job_id = store
        .enqueue(NewJob::new(BLOCKING_JOB_TYPE, serde_json::json!({}), 5))
        .await?
        .job
        .id;
    let handler = Arc::new(BlockingHandler::new());
    let runner = WorkerRunner::new(
        Arc::new(store),
        Arc::<BlockingHandler>::clone(&handler),
        WorkerConfig {
            worker_id: "generated-pause-test".to_owned(),
            concurrency: 2,
            poll_interval: Duration::from_millis(10),
            lease_duration: Duration::from_secs(3),
            job_timeout: Duration::from_secs(60),
            retry_initial: Duration::from_millis(10),
            retry_max: Duration::from_millis(200),
            ..WorkerConfig::default()
        },
    )?;
    let health = runner.store_health();
    let shutdown = ShutdownToken::new(Duration::from_secs(10));
    let task = tokio::spawn(runner.run(shutdown.clone()));

    tokio::time::timeout(Duration::from_secs(10), handler.started.notified()).await?;
    fixture.fault()?.pause().await?;
    let unready = tokio::time::timeout(Duration::from_secs(20), async {
        while health.is_healthy() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    fixture.fault()?.resume().await?;
    assert!(
        unready.is_ok(),
        "a paused store must mark the worker unhealthy"
    );
    assert!(
        !task.is_finished(),
        "a store outage must not end the runner"
    );

    let finished = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            handler.release.notify_waiters();
            let status: String = sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
                .bind(job_id)
                .fetch_one(&pool)
                .await?;
            if status == "succeeded" {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    shutdown.trigger();
    handler.release.notify_waiters();
    task.await??;
    finished??;
    assert_eq!(
        handler.max_running.load(Ordering::SeqCst),
        1,
        "the job must never run twice at once"
    );
    assert!(handler.attempts.load(Ordering::SeqCst) >= 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; pauses PostgreSQL under a running worker"]
async fn a_paused_postgres_marks_the_worker_unready_and_the_job_still_finishes()
-> Result<(), Box<dyn Error>> {
    // Pauses the server, so it cannot share one.
    let fixture = database::options()?.with_own_container().start().await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect(database::app_url(&fixture)?)
        .await?;
    let runner = demo_runner(&pool)?;
    let health = runner.store_health();
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let task = tokio::spawn(runner.run(shutdown.clone()));

    fixture.fault()?.pause().await?;
    let unready = tokio::time::timeout(Duration::from_secs(20), async {
        while health.is_healthy() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    fixture.fault()?.resume().await?;
    assert!(
        unready.is_ok(),
        "a paused store must mark the worker unhealthy"
    );

    let service = ItemService::new(
        Arc::new(PostgresItemRepository::new(pool.clone())),
        SystemClock,
        OsSecretRng,
    );
{% if context.auth_enabled %}    let item = sessions::system_writes(service.create(
        &sessions::caller(),
        "paused-owner",
        "paused fixture".to_owned(),
    ))
    .await?;
{% else %}    let item = service
        .create("paused-owner", "paused fixture".to_owned())
        .await?;
{% endif %}    let finished = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM job_outbox WHERE payload->>'item_id' = $1")
                    .bind(item.id.to_string())
                    .fetch_optional(&pool)
                    .await?;
            if status.as_deref() == Some("succeeded") && health.is_healthy() {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    finished??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for durable worker verification"]
async fn two_owners_with_one_item_id_each_get_their_job() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;
    let repository = PostgresItemRepository::new(pool.clone());
    let id = uuid::Uuid::now_v7();
    for owner in ["first-owner", "second-owner"] {
{% if context.auth_enabled %}        let item = Item::new(id, owner, "same ID")?;
        sessions::system_writes(repository.create(&sessions::caller(), item)).await?;
{% else %}        repository.create(Item::new(id, owner, "same ID")?).await?;
{% endif %}    }
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE payload->>'item_id' = $1")
            .bind(id.to_string())
            .fetch_one(&pool)
            .await?;
    assert_eq!(jobs, 2);
    Ok(())
}

fn demo_runner(pool: &sqlx::PgPool) -> Result<WorkerRunner<DemoJobHandler>, Box<dyn Error>> {
    Ok(WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool.clone())),
        Arc::new(DemoJobHandler::new({% if context.auth_enabled %}PostgresJobStore::new(pool.clone()){% endif %})),
        WorkerConfig {
            worker_id: "generated-worker-test".to_owned(),
            concurrency: 1,
            poll_interval: Duration::from_millis(10),
            lease_duration: Duration::from_secs(5),
            job_timeout: Duration::from_secs(2),
            cancellation_poll_interval: Duration::from_millis(10),
            retry_initial: Duration::from_millis(10),
            retry_max: Duration::from_millis(20),
            ..WorkerConfig::default()
        },
    )?)
}

async fn run_until_succeeded<H: JobHandler>(
    runner: WorkerRunner<H>,
    pool: &sqlx::PgPool,
    job_id: uuid::Uuid,
) -> Result<(), Box<dyn Error>> {
    let shutdown = ShutdownToken::new(Duration::from_secs(2));
    let task = tokio::spawn(runner.run(shutdown.clone()));
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
                .bind(job_id)
                .fetch_one(pool)
                .await?;
            if status == "succeeded" {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    finished??;
    Ok(())
}

const PRIVATE_VALUE: &str = "a private note";

async fn claim_created_item(
    jobs: &PostgresJobStore,
    payload: serde_json::Value,
) -> Result<ClaimedJob, Box<dyn Error>> {
    jobs.enqueue(NewJob::new(ITEM_CREATED_JOB_TYPE, payload, 1))
        .await?;
    let types = [ITEM_CREATED_JOB_TYPE];
    let lease = Duration::from_secs(60);
    let claimed = jobs
        .claim("worker", &types, jiff::Timestamp::now(), lease)
        .await?;
    Ok(claimed.ok_or("no job to claim")?)
}

async fn handle_item(
    handler: &DemoJobHandler,
    job: &ClaimedJob,
) -> Result<baukit_test::TraceCapture, Box<dyn Error>> {
    let cancellation = JobCancellation::detached(JobLease::of(job, "worker"));
    let capture = baukit_test::TraceCapture::install();
    let failed = handler.handle(job, cancellation).await;
    assert!(failed.is_err());
    Ok(capture)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_unreadable_payload_logs_its_cause_and_no_value() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let job = claim_created_item(&jobs, serde_json::json!({"item_id": PRIVATE_VALUE})).await?;

    let handler = DemoJobHandler::new({% if context.auth_enabled %}jobs{% endif %});
    let capture = handle_item(&handler, &job).await?;

    let lines = capture.log_lines();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    let line = lines[0].to_string();
    assert!(line.contains("does not match the expected type"), "{line}");
    assert!(!line.contains(PRIVATE_VALUE), "{line}");
    Ok(())
}
{% if context.auth_enabled %}
#[test]
fn a_job_of_an_older_release_has_no_needed_permissions() -> Result<(), Box<dyn Error>> {
    let queued = |requested_by: serde_json::Value| {
        serde_json::from_value::<ItemCreatedJob>(serde_json::json!({
            "item_id": uuid::Uuid::nil(),
            "requested_by": requested_by,
        }))
    };
    let requester = serde_json::json!({
        "user_id": uuid::Uuid::nil(),
        "via": Via::ApiToken(uuid::Uuid::nil()),
    });
    assert_eq!(queued(requester.clone())?.requested_by.needed, None);

    let mut requester = requester;
    requester["needed"] = serde_json::json!(["items:write"]);
    let stored = queued(requester)?.requested_by.needed.ok_or("a list")?;
    assert_eq!(stored.iter().collect::<Vec<_>>(), ["items:write"]);
    Ok(())
}

async fn claim_item_of_a_token(jobs: &PostgresJobStore) -> Result<ClaimedJob, Box<dyn Error>> {
    let payload = serde_json::to_value(ItemCreatedJob {
        item_id: uuid::Uuid::now_v7(),
        requested_by: Requester {
            user_id: Some(uuid::Uuid::now_v7()),
            via: Via::ApiToken(uuid::Uuid::now_v7()),
            needed: None,
        },
    })?;
    claim_created_item(jobs, payload).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_credential_check_that_cannot_run_logs_its_cause_once() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let owner = database::owner_pool(&fixture).await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let job = claim_item_of_a_token(&jobs).await?;
    let handler = DemoJobHandler::new(jobs);
    sqlx::raw_sql("ALTER TABLE api_tokens RENAME TO moved_tokens")
        .execute(&owner)
        .await?;

    let unread = handle_item(&handler, &job).await?;
    assert_eq!(causes(&unread, "SQLSTATE 42P01"), 1);

    pool.close().await;
    let unreachable = handle_item(&handler, &job).await?;
    assert_eq!(causes(&unreachable, "closed pool"), 1);
    owner.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cancellation_that_fails_logs_its_cause_once() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let owner = database::owner_pool(&fixture).await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let job = claim_item_of_a_token(&jobs).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION reject() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN PERFORM 'a private note'::text::uuid; RETURN NULL; END $$;
         CREATE TRIGGER reject BEFORE UPDATE ON job_outbox
         FOR EACH ROW EXECUTE FUNCTION reject()",
    )
    .execute(&owner)
    .await?;

    let capture = handle_item(&DemoJobHandler::new(jobs), &job).await?;

    baukit_test::assert_failure_logged_once(&capture, PRIVATE_VALUE);
    owner.close().await;
    pool.close().await;
    Ok(())
}

fn causes(capture: &baukit_test::TraceCapture, cause: &str) -> usize {
    let lines = capture.log_lines();
    lines
        .iter()
        .filter(|line| line.to_string().contains(cause))
        .count()
}
{% endif %}