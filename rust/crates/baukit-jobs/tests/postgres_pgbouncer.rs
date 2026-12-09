#![cfg(test)]
use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_jobs::{
    ClaimedJob, JOB_ENQUEUED_CHANNEL, JobCancellation, JobError, JobHandler, JobStore as _,
    JobWakeup, NewJob, PostgresJobStore, WorkerConfig, WorkerRunner, spawn_enqueue_listener,
};
use baukit_runtime::ShutdownToken;
use baukit_test::{PostgresTestContainer, StartContainer as _};
use serde_json::json;
use sqlx::{PgPool, postgres::PgListener};
use testcontainers::{
    ContainerAsync, GenericImage, ImageExt as _,
    core::{IntoContainerPort as _, WaitFor},
};
use tokio::{sync::Notify, time::Instant};

const PGBOUNCER_IMAGE: &str = "ghcr.io/cloudnative-pg/pgbouncer";
const PGBOUNCER_TAG: &str =
    "1.26.1@sha256:9f648625e11f67f5171f1edd31648c7d02a1a4a5e1b8adf7d4a9db30dce8c22b";
const PGBOUNCER_PORT: u16 = 6432;
const POSTGRES_PORT: u16 = 5432;
const QUIET_WINDOW: Duration = Duration::from_secs(3);
const DELIVERY_LIMIT: Duration = Duration::from_secs(5);
const WAKE_LATENCY_BOUND: Duration = Duration::from_millis(500);
const SETTLE: Duration = Duration::from_secs(10);
const JOB: &str = "pgbouncer.wake";

struct Fixture {
    _postgres: PostgresTestContainer,
    _pgbouncer: ContainerAsync<GenericImage>,
    direct: PgPool,
    pooled: PgPool,
}

async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    // PgBouncer reaches the server over the container's bridge address.
    let postgres = baukit_test::PostgresTestOptions::new()
        .with_own_container()
        .with_migrations(migrations)
        .start()
        .await?;
    let container = postgres
        .container()
        .ok_or("the PgBouncer test needs a Docker PostgreSQL container")?;
    let server = container.get_bridge_ip_address().await?;
    let ini = format!(
        "[databases]\n* = host={server} port={POSTGRES_PORT}\n\n[pgbouncer]\n\
         listen_addr = 0.0.0.0\nlisten_port = {PGBOUNCER_PORT}\nauth_type = plain\n\
         auth_file = /etc/pgbouncer/userlist.txt\npool_mode = transaction\n\
         max_prepared_statements = 200\ndefault_pool_size = 4\n\
         ignore_startup_parameters = extra_float_digits,options\n"
    );
    let pgbouncer = GenericImage::new(PGBOUNCER_IMAGE, PGBOUNCER_TAG)
        .with_exposed_port(PGBOUNCER_PORT.tcp())
        .with_wait_for(WaitFor::message_on_either_std("process up"))
        .with_copy_to("/etc/pgbouncer/pgbouncer.ini", ini.into_bytes())
        .with_copy_to(
            "/etc/pgbouncer/userlist.txt",
            b"\"postgres\" \"postgres\"\n".to_vec(),
        )
        .with_labels(baukit_test::container_labels())
        .start_container()
        .await?;
    let host = pgbouncer.get_host().await?;
    let port = pgbouncer.get_host_port_ipv4(PGBOUNCER_PORT).await?;
    let pooled = PgPool::connect(&format!(
        "postgres://postgres:postgres@{host}:{port}/postgres"
    ))
    .await?;
    let direct = PgPool::connect(postgres.connection_url()).await?;
    Ok(Fixture {
        _postgres: postgres,
        _pgbouncer: pgbouncer,
        direct,
        pooled,
    })
}

async fn notify(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_notify($1, 'probe')")
        .bind(JOB_ENQUEUED_CHANNEL)
        .execute(pool)
        .await
        .map(|_| ())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn listen_through_transaction_mode_pgbouncer_misses_notifications()
-> Result<(), Box<dyn Error>> {
    let fixture = fixture().await?;
    let mut pooled_listener = PgListener::connect_with(&fixture.pooled).await?;
    pooled_listener.eager_reconnect(false);
    pooled_listener.listen(JOB_ENQUEUED_CHANNEL).await?;
    let mut direct_listener = PgListener::connect_with(&fixture.direct).await?;
    direct_listener.listen(JOB_ENQUEUED_CHANNEL).await?;

    notify(&fixture.direct).await?;
    notify(&fixture.pooled).await?;

    let direct = tokio::time::timeout(DELIVERY_LIMIT, direct_listener.recv()).await??;
    assert_eq!(direct.channel(), JOB_ENQUEUED_CHANNEL);
    let pooled = tokio::time::timeout(QUIET_WINDOW, pooled_listener.try_recv()).await;
    println!("pooled listener after NOTIFY: {pooled:?}");
    assert!(
        !matches!(pooled, Ok(Ok(Some(_)))),
        "a LISTEN through transaction-mode PgBouncer received {pooled:?}"
    );
    Ok(())
}

struct Counts(Notify);

impl JobHandler for Counts {
    fn job_types(&self) -> &'static [&'static str] {
        &[JOB]
    }

    fn handle<'a>(
        &'a self,
        _job: &'a ClaimedJob,
        _cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        Box::pin(async move {
            self.0.notify_one();
            Ok(())
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_direct_listener_wakes_a_runner_that_claims_through_pgbouncer()
-> Result<(), Box<dyn Error>> {
    let fixture = fixture().await?;
    let store = PostgresJobStore::new(fixture.pooled.clone());
    let handler = Arc::new(Counts(Notify::new()));
    let shutdown = ShutdownToken::new(Duration::from_secs(5));
    let wakeup = JobWakeup::new();
    let listener = spawn_enqueue_listener(fixture.direct.clone(), wakeup.clone(), shutdown.clone());
    let config = WorkerConfig {
        worker_id: "pgbouncer".to_owned(),
        queue: "pgbouncer",
        poll_interval: Duration::from_millis(250),
        idle_poll_max: Duration::from_secs(5),
        ..WorkerConfig::default()
    };
    let runner = WorkerRunner::new(
        Arc::new(store.clone()),
        Arc::<Counts>::clone(&handler),
        config,
    )?
    .with_wakeup(wakeup);
    let task = tokio::spawn(runner.run(shutdown.clone()));
    tokio::time::sleep(SETTLE).await;

    let enqueued = Instant::now();
    store.enqueue(NewJob::new(JOB, json!({}), 1)).await?;
    tokio::time::timeout(DELIVERY_LIMIT, handler.0.notified()).await?;
    let latency = enqueued.elapsed();
    assert!(latency < WAKE_LATENCY_BOUND, "{latency:?}");

    shutdown.trigger();
    task.await??;
    listener.await?;
    Ok(())
}
