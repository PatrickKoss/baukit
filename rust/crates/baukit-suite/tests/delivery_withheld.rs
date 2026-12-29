//! An event the product holds back ends its job as withheld.
#![cfg(feature = "jobs")]
use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use baukit_jobs::{
    Job, JobLease, JobStatus, JobStore, MemoryJobStore, NewJob, PostgresJobStore, WorkerConfig,
    WorkerRunner,
};
use baukit_suite::adapters::jobs::SuiteJobHandler;
use baukit_suite::adapters::postgres::PostgresSuiteLinkStore;
use baukit_suite::domain::{
    DeliveryAction, SUITE_DELIVERY_WITHHELD, SUITE_EVENTS_DELIVER_JOB_TYPE, SUITE_MAX_REPLAY_DAYS,
    SuiteDeliverJobV1, SuiteEvent, SuiteRevokeJobV1,
};
use baukit_suite::ports::{DeliveryLease, SuiteCleanupOutcome, SuiteLinkStore, SuiteStoreError};
use baukit_suite::services::{SuiteDeliveryRunner, SuiteServiceError};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx;
use sqlx::PgPool;
use uuid::Uuid;

use crate::ring;

type TestResult = Result<(), Box<dyn Error>>;

const WORKER: &str = "suite-worker";
const TEST_LIMIT: Duration = Duration::from_secs(10);

enum Outbox {
    Memory(MemoryJobStore),
    Postgres(PostgresSuiteLinkStore),
}

/// Stands in for a product's runner that finds no consent for any event.
struct NoConsent {
    outbox: Outbox,
    withheld: Mutex<Vec<Uuid>>,
}

impl NoConsent {
    fn new(outbox: Outbox) -> Arc<Self> {
        Arc::new(Self {
            outbox,
            withheld: Mutex::default(),
        })
    }

    fn withheld(&self) -> Vec<Uuid> {
        self.withheld
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SuiteDeliveryRunner for NoConsent {
    async fn deliver(
        &self,
        _: SuiteDeliverJobV1,
        _: Timestamp,
        _: &DeliveryLease,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        Ok(DeliveryAction::Withheld)
    }

    async fn revoke(
        &self,
        _: SuiteRevokeJobV1,
        _: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        Ok(DeliveryAction::Delivered)
    }

    async fn withhold(
        &self,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> Result<(), SuiteServiceError> {
        match &self.outbox {
            Outbox::Memory(jobs) => {
                let lease = JobLease::new(lease.job_id, lease.worker_id.clone(), lease.claim);
                let held = jobs
                    .complete(&lease, now)
                    .await
                    .map_err(|error| SuiteStoreError::Storage(error.to_string()))?;
                if !held {
                    return Err(SuiteStoreError::Storage("lease was lost".into()).into());
                }
            }
            Outbox::Postgres(store) => store.withhold_delivery(lease, now).await?,
        }
        self.withheld
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(lease.job_id);
        Ok(())
    }

    async fn cleanup(&self, _: Timestamp) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
        Ok(SuiteCleanupOutcome::default())
    }
}

pub(crate) fn delivery_job(link_id: Uuid) -> Result<NewJob, serde_json::Error> {
    let event = SuiteEvent::connection_test(Uuid::now_v7(), Timestamp::now());
    let job = SuiteDeliverJobV1::new(
        link_id,
        event.envelope(&Uuid::now_v7().to_string(), "alpha"),
        false,
    );
    Ok(NewJob::new(
        SUITE_EVENTS_DELIVER_JOB_TYPE,
        serde_json::to_value(job)?,
        3,
    ))
}

/// Runs the suite worker until the runner withheld one event.
async fn work_until_withheld<S: JobStore>(store: S, runner: &Arc<NoConsent>) -> TestResult {
    let shutdown = baukit_runtime::ShutdownToken::new(TEST_LIMIT);
    let worker = WorkerRunner::new(
        Arc::new(store),
        Arc::new(SuiteJobHandler::new(Arc::clone(runner))),
        WorkerConfig {
            queue: "suite-events",
            worker_id: WORKER.to_owned(),
            poll_interval: Duration::from_millis(5),
            ..WorkerConfig::default()
        },
    )?;
    let task = tokio::spawn(worker.run(shutdown.clone()));
    let finished = tokio::time::timeout(TEST_LIMIT, async {
        while runner.withheld().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    finished.map_err(|_| "the worker never recorded the event as withheld".into())
}

#[tokio::test]
async fn the_worker_records_a_withheld_event_once_and_ends_its_job() -> TestResult {
    let jobs = MemoryJobStore::new();
    let id = jobs.enqueue(delivery_job(Uuid::now_v7())?).await?.job.id;
    let runner = NoConsent::new(Outbox::Memory(jobs.clone()));

    work_until_withheld(jobs.clone(), &runner).await?;

    assert_eq!(runner.withheld(), [id]);
    let rows = jobs.jobs();
    let states: Vec<_> = rows
        .iter()
        .map(|job: &Job| (job.status, job.attempts))
        .collect();
    assert_eq!(states, [(JobStatus::Succeeded, 1)]);
    Ok(())
}

pub(crate) async fn outbox() -> Result<(baukit_test::PostgresTestContainer, PgPool), Box<dyn Error>>
{
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
        baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
        baukit_suite::SUITE_MIGRATION_SQL,
        baukit_suite::SUITE_RUNTIME_MIGRATION_SQL,
        baukit_suite::SUITE_LOCK_ORDER_MIGRATION_SQL,
        baukit_suite::SUITE_RECORD_IDS_MIGRATION_SQL,
        baukit_suite::SUITE_DELIVERY_PROBES_MIGRATION_SQL,
        baukit_suite::SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    ring::migrate(&pool).await?;
    Ok((container, pool))
}

async fn row(pool: &PgPool, id: Uuid) -> Result<(String, Option<String>), sqlx::Error> {
    sqlx::query_as("SELECT status, last_error FROM job_outbox WHERE id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_outbox_row_says_withheld() -> TestResult {
    let (_container, pool) = outbox().await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let id = jobs.enqueue(delivery_job(Uuid::now_v7())?).await?.job.id;
    let store = PostgresSuiteLinkStore::new(pool.clone());
    let runner = NoConsent::new(Outbox::Postgres(store));

    work_until_withheld(jobs, &runner).await?;

    let withheld = (
        "succeeded".to_owned(),
        Some(SUITE_DELIVERY_WITHHELD.to_owned()),
    );
    assert_eq!(row(&pool, id).await?, withheld);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_stale_attempt_cannot_withhold() -> TestResult {
    let (_container, pool) = outbox().await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let id = jobs.enqueue(delivery_job(Uuid::now_v7())?).await?.job.id;
    let lease_for = Duration::from_secs(30);
    let types = [SUITE_EVENTS_DELIVER_JOB_TYPE];
    let start = Timestamp::now();
    let first = jobs.claim(WORKER, &types, start, lease_for).await?;
    let later = start + SignedDuration::from_mins(1);
    jobs.claim(WORKER, &types, later, lease_for).await?;
    let stale = DeliveryLease {
        job_id: id,
        worker_id: WORKER.to_owned(),
        claim: first.ok_or("first claim")?.claims,
    };

    let store = PostgresSuiteLinkStore::new(pool.clone());
    assert!(store.withhold_delivery(&stale, later).await.is_err());

    assert_eq!(row(&pool, id).await?, ("running".to_owned(), None));
    Ok(())
}

/// A link made eight days ago that never delivered or received an event.
pub(crate) async fn idle_link(pool: &PgPool, now: Timestamp) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO suite_links(id,user_id,peer_app,role,remote_link_id,remote_subject,
         secret_ciphertext,secret_nonce,secret_ring,secret_key_version,secret_record_id,
         sends,receives,created_at)
         VALUES($1,$2,'beta','authorizer',$3,'remote','\\x01','\\x02','suite',1,$4,'{}','{}',$5)",
    )
    .bind(id)
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind((now - SignedDuration::from_hours(24 * 8)).to_sqlx())
    .execute(pool)
    .await?;
    Ok(id)
}

async fn connected_links(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM suite_links WHERE status<>'revoked' ORDER BY id")
        .fetch_all(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_link_with_a_withheld_event_stays_until_no_replay_can_send_it() -> TestResult {
    let (_container, pool) = outbox().await?;
    let now = Timestamp::now();
    let (withheld, unused) = (idle_link(&pool, now).await?, idle_link(&pool, now).await?);
    let jobs = PostgresJobStore::new(pool.clone());
    let job = jobs.enqueue(delivery_job(withheld)?).await?.job.id;
    let store = PostgresSuiteLinkStore::new(pool.clone());
    let runner = NoConsent::new(Outbox::Postgres(PostgresSuiteLinkStore::new(pool.clone())));
    work_until_withheld(jobs, &runner).await?;

    assert_eq!(store.cleanup(now).await?.unused_links, 1);
    assert_eq!(
        connected_links(&pool).await?,
        [withheld],
        "{unused} was never used"
    );

    let after_the_jobs = now + SignedDuration::from_hours(24 * 31);
    assert_eq!(store.cleanup(after_the_jobs).await?.terminal_jobs, 1);
    assert!(matches!(
        row(&pool, job).await,
        Err(sqlx::Error::RowNotFound)
    ));
    let replay_days = i64::from(SUITE_MAX_REPLAY_DAYS);
    let last_day = now + SignedDuration::from_hours(24 * (replay_days - 1));
    assert_eq!(store.cleanup(last_day).await?.unused_links, 0);
    assert_eq!(connected_links(&pool).await?, [withheld]);

    let nothing_to_replay = now + SignedDuration::from_hours(24 * (replay_days + 1));
    assert_eq!(store.cleanup(nothing_to_replay).await?.unused_links, 1);
    assert!(connected_links(&pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_migration_keeps_links_whose_events_were_withheld_before_it() -> TestResult {
    let (_container, pool) = outbox().await?;
    let now = Timestamp::now();
    let (withheld, unused) = (idle_link(&pool, now).await?, idle_link(&pool, now).await?);
    let jobs = PostgresJobStore::new(pool.clone());
    let job = jobs.enqueue(delivery_job(withheld)?).await?.job.id;
    sqlx::query("UPDATE job_outbox SET status='succeeded', last_error=$2 WHERE id=$1")
        .bind(job)
        .bind(SUITE_DELIVERY_WITHHELD)
        .execute(&pool)
        .await?;

    sqlx::raw_sql(baukit_suite::SUITE_LINK_WITHHELD_MIGRATION_SQL)
        .execute(&pool)
        .await?;

    let store = PostgresSuiteLinkStore::new(pool.clone());
    assert_eq!(store.cleanup(now).await?.unused_links, 1);
    assert_eq!(
        connected_links(&pool).await?,
        [withheld],
        "{unused} was never used"
    );
    Ok(())
}
