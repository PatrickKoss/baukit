use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_audit::{
    AuditChain, AuditEvent, AuditLog, AuditMaintenanceJob, BROKEN_TENANTS_METRIC, LoginMethod,
    MAINTENANCE_JOB_TYPE, Outcome, PostgresAuditLog, RetentionPolicy, SubjectRef, TenantId,
    VERIFICATIONS_METRIC, purges,
};
use baukit_core::maintenance::{PurgeError, Purges};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::metrics;
use baukit_test::{PostgresAppRole, PostgresTestOptions};
use jiff::{SignedDuration, Timestamp};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use sqlx::{PgPool, postgres::PgConnectOptions};
use uuid::Uuid;

const JOB_MIGRATIONS: [&str; 11] = [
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
];
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

async fn fixture() -> Result<(baukit_test::PostgresTestContainer, PgPool), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in JOB_MIGRATIONS {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    Ok((container, pool))
}

fn login() -> AuditEvent {
    AuditEvent::Login {
        subject: SubjectRef::from_uuid(Uuid::new_v4()),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

async fn tamper(pool: &PgPool, tenant: &str) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::raw_sql("ALTER TABLE baukit_audit_entries DISABLE TRIGGER baukit_audit_entries_guard")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "UPDATE baukit_audit_entries SET payload = jsonb_set(payload, '{method}', '\"api_token\"') \
         WHERE tenant_id = $1 AND seq = 1",
    )
    .bind(tenant)
    .execute(&mut *transaction)
    .await?;
    sqlx::raw_sql("ALTER TABLE baukit_audit_entries ENABLE TRIGGER baukit_audit_entries_guard")
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await
}

async fn jobs_in(pool: &PgPool, status: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM job_outbox WHERE job_type = $1 AND status = $2")
        .bind(MAINTENANCE_JOB_TYPE)
        .bind(status)
        .fetch_one(pool)
        .await
}

type Sample = (
    metrics_util::CompositeKey,
    Option<metrics::Unit>,
    Option<metrics::SharedString>,
    DebugValue,
);

fn metric(samples: &[Sample], name: &str, outcome: Option<&str>) -> Option<f64> {
    samples
        .iter()
        .find(|(key, _, _, _)| {
            key.key().name() == name
                && outcome.is_none_or(|wanted| {
                    key.key()
                        .labels()
                        .any(|label| label.key() == "outcome" && label.value() == wanted)
                })
        })
        .and_then(|(_, _, _, value)| match value {
            DebugValue::Counter(count) => u32::try_from(*count).ok().map(f64::from),
            DebugValue::Gauge(gauge) => Some(gauge.into_inner()),
            DebugValue::Histogram(_) => None,
        })
}

/// Runs one maintenance slot through a real worker and returns the metrics it recorded.
async fn run_one_slot(pool: &PgPool) -> Result<Vec<Sample>, Box<dyn Error>> {
    let store = PostgresJobStore::new(pool.clone());
    let job = AuditMaintenanceJob::new(
        PostgresAuditLog::new(pool.clone()),
        store.clone(),
        RetentionPolicy::default(),
    )?;
    job.enqueue_initial(Timestamp::now()).await?;
    let recurring = job.recurring();
    let runner = WorkerRunner::new(
        Arc::new(store),
        Arc::new(job),
        WorkerConfig {
            poll_interval: POLL,
            ..WorkerConfig::default()
        },
    )?
    .with_recurring(recurring)?;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = tokio::spawn(runner.run(shutdown.clone()));
    let finished = tokio::time::timeout(WAIT, async {
        while jobs_in(pool, "succeeded").await? < 1 {
            tokio::time::sleep(POLL).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await;
    shutdown.trigger();
    worker.await??;
    finished??;
    Ok(snapshotter.snapshot().into_vec())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn maintenance_slot_counts_an_intact_chain_and_schedules_the_next()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    log.append(&TenantId::new("tenant-a")?, &login(), Timestamp::now())
        .await?;

    let samples = run_one_slot(&pool).await?;

    assert_eq!(
        metric(&samples, VERIFICATIONS_METRIC, Some("intact")),
        Some(1.0)
    );
    assert_eq!(metric(&samples, VERIFICATIONS_METRIC, Some("broken")), None);
    assert_eq!(metric(&samples, BROKEN_TENANTS_METRIC, None), Some(0.0));
    assert_eq!(jobs_in(&pool, "pending").await?, 1, "next daily slot");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn maintenance_slot_reports_a_broken_chain_without_failing_the_job()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let intact = TenantId::new("tenant-a")?;
    let broken = TenantId::new("tenant-b")?;
    log.append(&intact, &login(), Timestamp::now()).await?;
    log.append(&broken, &login(), Timestamp::now()).await?;
    tamper(&pool, "tenant-b").await?;

    let samples = run_one_slot(&pool).await?;

    assert_eq!(
        metric(&samples, VERIFICATIONS_METRIC, Some("intact")),
        Some(1.0)
    );
    assert_eq!(
        metric(&samples, VERIFICATIONS_METRIC, Some("broken")),
        Some(1.0)
    );
    assert_eq!(metric(&samples, BROKEN_TENANTS_METRIC, None), Some(1.0));
    assert_eq!(jobs_in(&pool, "failed").await?, 0);
    assert_eq!(jobs_in(&pool, "pending").await?, 1, "next daily slot");
    Ok(())
}

const APPENDS_ONLY: &str = "\
    GRANT SELECT, INSERT ON baukit_audit_entries TO audit_writer; \
    GRANT SELECT, INSERT, UPDATE ON baukit_audit_heads TO audit_writer; \
    CREATE ROLE audit_retention LOGIN PASSWORD 'retention'; \
    GRANT SELECT, DELETE, UPDATE (payload) ON baukit_audit_entries TO audit_retention; \
    GRANT SELECT, UPDATE ON baukit_audit_heads TO audit_retention;";

async fn purge_all(purges: &Purges, now: Timestamp) -> Result<u64, PurgeError> {
    let mut deleted = 0;
    for purge in purges.as_slice() {
        loop {
            let batch = purge.batch(now).await?;
            deleted += batch.deleted;
            if !batch.more {
                break;
            }
        }
    }
    Ok(deleted)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_login_purges_entries_that_the_writer_cannot_delete() -> Result<(), Box<dyn Error>>
{
    let writer = PostgresAppRole::new("audit_writer", "writer")?.with_migration_grants_only();
    let container = PostgresTestOptions::new()
        .with_own_container()
        .with_migrations(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations"))
        .with_app_role(writer)
        .start()
        .await?;
    let owner = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(APPENDS_ONLY).execute(&owner).await?;
    let writer = PgPool::connect(container.app_connection_url().ok_or("no app role")?).await?;
    let retention = PgPool::connect_with(
        container
            .connection_url()
            .parse::<PgConnectOptions>()?
            .username("audit_retention")
            .password("retention"),
    )
    .await?;
    let tenant = TenantId::new("tenant-a")?;
    let log = PostgresAuditLog::new(writer);
    let written = Timestamp::now();
    for _ in 0..3 {
        log.append(&tenant, &login(), written).await?;
    }
    let expired = written.checked_add(SignedDuration::from_hours(24 * 4000))?;

    let refused = purge_all(&purges(log.clone(), RetentionPolicy::default()), expired).await;
    assert!(refused.is_err(), "the writer purged {refused:?}");
    assert_eq!(
        log.entries(&tenant, AuditChain::Main, 0, 10).await?.len(),
        3
    );

    let purges = purges(PostgresAuditLog::new(retention), RetentionPolicy::default());
    let deleted = purge_all(&purges, expired)
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(deleted, 3);
    assert_eq!(
        log.entries(&tenant, AuditChain::Main, 0, 10).await?.len(),
        0
    );
    log.append(&tenant, &login(), expired).await?;
    Ok(())
}
