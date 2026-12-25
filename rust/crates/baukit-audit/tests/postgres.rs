//! Docker-gated tests of the PostgreSQL adapter and its database-level guards.
use std::{error::Error, num::NonZeroU32, path::PathBuf, sync::Arc};

use baukit_audit::{
    Actor, AuditChain, AuditEvent, AuditLog as _, BROKEN_TENANTS_METRIC, ChainBreak,
    ChainVerification, Code, DataClass, LoginMethod, Outcome, PostgresAuditLog, RetentionCursor,
    RetentionOutcome, RetentionPolicy, SubjectRef, TenantId, TenantVerification,
    VERIFICATIONS_METRIC,
};
use baukit_telemetry::metrics;
use jiff::{SignedDuration, Timestamp};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use sqlx::{PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

const WRITERS: usize = 16;
const APPENDS_PER_WRITER: usize = 10;
const POOL_SIZE: u32 = 12;

async fn fixture() -> Result<(baukit_test::PostgresTestContainer, PgPool), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .connect(container.connection_url())
        .await?;
    Ok((container, pool))
}

fn tenant(name: &str) -> Result<TenantId, Box<dyn Error>> {
    Ok(TenantId::new(name)?)
}

fn login(subject: SubjectRef) -> AuditEvent {
    AuditEvent::Login {
        subject,
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

fn rotation() -> Result<AuditEvent, baukit_audit::AuditError> {
    Ok(AuditEvent::AdminAction {
        actor: Actor::System,
        action: Code::new("rotate.keys")?,
        target: None,
    })
}

async fn anchor(log: &PostgresAuditLog, tenant: &TenantId) -> Result<u64, Box<dyn Error>> {
    let head = log.head(tenant, AuditChain::Main).await?.ok_or("no head")?;
    Ok(head.anchor_seq)
}

fn subject() -> SubjectRef {
    SubjectRef::from_uuid(Uuid::new_v4())
}

async fn intact_count(log: &PostgresAuditLog, tenant: &TenantId) -> Result<u64, Box<dyn Error>> {
    match ChainVerification::new(log.clone())
        .verify_tenant(tenant)
        .await?
    {
        TenantVerification::Intact(count) => Ok(count),
        TenantVerification::Broken(_, chain_break) => Err(chain_break.into()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn parallel_appends_keep_one_chain() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = Arc::new(PostgresAuditLog::new(pool));
    let tenant = Arc::new(tenant("tenant-a")?);
    let mut writers = Vec::new();
    for _ in 0..WRITERS {
        let log = Arc::clone(&log);
        let tenant = Arc::clone(&tenant);
        writers.push(tokio::spawn(async move {
            for _ in 0..APPENDS_PER_WRITER {
                log.append(&tenant, &login(subject()), Timestamp::now())
                    .await?;
            }
            Ok::<_, baukit_audit::AuditError>(())
        }));
    }
    for writer in writers {
        writer.await??;
    }
    let expected = u64::try_from(WRITERS * APPENDS_PER_WRITER)?;
    let head = log
        .head(&tenant, AuditChain::Main)
        .await?
        .ok_or("no head")?;
    assert_eq!(head.seq, expected);
    assert_eq!(intact_count(&log, &tenant).await?, expected);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn update_delete_and_truncate_are_denied() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = tenant("tenant-a")?;
    log.append(&tenant, &login(subject()), Timestamp::now())
        .await?;
    log.append(&tenant, &login(subject()), Timestamp::now())
        .await?;

    let denied = [
        "UPDATE baukit_audit_entries SET event_type = 'admin_action' WHERE seq = 1",
        "UPDATE baukit_audit_entries SET payload = '{}'::jsonb WHERE seq = 1",
        "UPDATE baukit_audit_entries SET payload = NULL, data_class = 'privacy' WHERE seq = 1",
        "DELETE FROM baukit_audit_entries WHERE seq = 1",
        "TRUNCATE baukit_audit_entries CASCADE",
        "UPDATE baukit_audit_heads SET seq = 1",
        "UPDATE baukit_audit_heads SET hash = set_byte(hash, 0, get_byte(hash, 0) # 1)",
        "UPDATE baukit_audit_heads SET anchor_seq = 1, anchor_prev_hash = hash",
        "DELETE FROM baukit_audit_heads",
    ];
    for statement in denied {
        let error = sqlx::query(statement)
            .execute(&pool)
            .await
            .err()
            .ok_or_else(|| format!("allowed: {statement}"))?;
        let code = error
            .as_database_error()
            .and_then(|database| database.code())
            .ok_or("no SQLSTATE")?;
        assert_eq!(code, "42501", "{statement}");
    }
    let redact = sqlx::query("UPDATE baukit_audit_entries SET payload = NULL WHERE seq = 1")
        .execute(&pool)
        .await?;
    assert_eq!(redact.rows_affected(), 1, "redaction alone is allowed");
    assert_eq!(intact_count(&log, &tenant).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn reads_are_scoped_to_the_tenant() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool);
    let owner = tenant("tenant-a")?;
    let other = tenant("tenant-b")?;
    log.append(&owner, &login(subject()), Timestamp::now())
        .await?;
    log.append(&owner, &login(subject()), Timestamp::now())
        .await?;

    assert_eq!(log.entries(&owner, AuditChain::Main, 0, 10).await?.len(), 2);
    assert!(
        log.entries(&other, AuditChain::Main, 0, 10)
            .await?
            .is_empty(),
        "second tenant sees nothing"
    );
    assert!(log.head(&other, AuditChain::Main).await?.is_none());

    let foreign = log
        .append(&other, &login(subject()), Timestamp::now())
        .await?;
    assert_eq!(foreign.seq, 1, "each tenant has its own chain");
    let owner_entries = log.entries(&owner, AuditChain::Main, 0, 10).await?;
    assert!(owner_entries.iter().all(|entry| entry.tenant == owner));
    assert_eq!(intact_count(&log, &owner).await?, 2);
    assert_eq!(intact_count(&log, &other).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn retention_deletes_the_expired_prefix_and_keeps_the_chain() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = tenant("tenant-a")?;
    let policy = RetentionPolicy::default().with_days(DataClass::Administration, 1_000)?;
    let now = Timestamp::now();
    let old = now - SignedDuration::from_hours(24 * 500);
    for event in [
        login(subject()),
        login(subject()),
        rotation()?,
        login(subject()),
    ] {
        log.append(&tenant, &event, old).await?;
    }
    log.append(&tenant, &login(subject()), now).await?;

    let outcome = log.apply_retention(&tenant, &policy, now).await?;
    assert_eq!(
        outcome,
        RetentionOutcome {
            redacted: 3,
            deleted: 2
        },
        "every expired payload, and the two logins before the entry that stays longer"
    );
    let entries = log.entries(&tenant, AuditChain::Main, 0, 10).await?;
    let kept: Vec<(u64, bool)> = entries
        .iter()
        .map(|entry| (entry.seq, entry.payload.is_some()))
        .collect();
    assert_eq!(kept, [(3, true), (4, false), (5, true)]);
    assert_eq!(anchor(&log, &tenant).await?, 3);
    assert_eq!(intact_count(&log, &tenant).await?, 3);

    let delete = sqlx::query("DELETE FROM baukit_audit_entries WHERE seq = 3")
        .execute(&pool)
        .await;
    assert!(delete.is_err(), "rows at or above the anchor stay");

    let all_expired = now + SignedDuration::from_hours(24 * 4000);
    log.apply_retention(&tenant, &policy, all_expired).await?;
    assert_eq!(anchor(&log, &tenant).await?, 6);
    assert_eq!(intact_count(&log, &tenant).await?, 0);
    let next = log.append(&tenant, &login(subject()), now).await?;
    assert_eq!(next.seq, 6);
    assert_eq!(intact_count(&log, &tenant).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn retention_in_batches_keeps_the_chain_after_each() -> Result<(), Box<dyn Error>> {
    const LIMIT: NonZeroU32 = NonZeroU32::new(2).unwrap();

    let (container, _pool) = fixture().await?;
    let options = baukit_test::nested_loop_connect_options(container.connection_url())?;
    let log = PostgresAuditLog::new(PgPool::connect_with(options).await?);
    let tenant = tenant("tenant-a")?;
    let now = Timestamp::now();
    let old = now - SignedDuration::from_hours(24 * 500);
    for _ in 0..5 {
        log.append(&tenant, &login(subject()), old).await?;
    }
    log.append(&tenant, &login(subject()), now).await?;

    let mut changed = Vec::new();
    let mut next = Some(RetentionCursor::START);
    while let Some(from) = next {
        let batch = log
            .retain_batch(&tenant, &RetentionPolicy::default(), now, from, LIMIT)
            .await?;
        intact_count(&log, &tenant).await?;
        if from.chain == AuditChain::Main {
            changed.push((batch.outcome.redacted, batch.outcome.deleted));
        }
        next = batch.next;
    }
    assert_eq!(changed, [(2, 0), (2, 0), (1, 0), (0, 2), (0, 2), (0, 1)]);
    assert_eq!(intact_count(&log, &tenant).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn forgetting_a_subject_unlinks_its_pseudonym() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool);
    let other = tenant("tenant-b")?;
    let tenant = tenant("tenant-a")?;
    let first = log.pseudonym(&tenant, "account-42").await?;
    assert_eq!(log.pseudonym(&tenant, "account-42").await?, first);
    assert_ne!(log.pseudonym(&other, "account-42").await?, first);
    log.append(&tenant, &login(first), Timestamp::now()).await?;

    assert!(log.forget_subject(&tenant, "account-42").await?);
    assert!(!log.forget_subject(&tenant, "account-42").await?);
    assert_ne!(log.pseudonym(&tenant, "account-42").await?, first);
    assert_eq!(
        intact_count(&log, &tenant).await?,
        1,
        "erasure leaves the chain intact"
    );
    Ok(())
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

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn verification_reports_a_tampered_chain() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let intact = tenant("tenant-a")?;
    let tampered = tenant("tenant-b")?;
    log.append(&intact, &login(subject()), Timestamp::now())
        .await?;
    log.append(&tampered, &login(subject()), Timestamp::now())
        .await?;
    log.append(
        &tampered,
        &AuditEvent::RoleChanged {
            actor: Actor::System,
            subject: subject(),
            role: Code::new("tenant.member")?,
            change: baukit_audit::RoleChange::Granted,
        },
        Timestamp::now(),
    )
    .await?;
    sqlx::raw_sql(
        "ALTER TABLE baukit_audit_entries DISABLE TRIGGER baukit_audit_entries_guard; \
         UPDATE baukit_audit_entries SET payload = jsonb_set(payload, '{role}', '\"tenant.owner\"') \
         WHERE tenant_id = 'tenant-b' AND seq = 2; \
         ALTER TABLE baukit_audit_entries ENABLE TRIGGER baukit_audit_entries_guard;",
    )
    .execute(&pool)
    .await?;

    let recorder = DebuggingRecorder::new();
    let summary = {
        let _guard = metrics::set_default_local_recorder(&recorder);
        ChainVerification::new(log.clone()).verify_all().await?
    };
    assert_eq!((summary.intact, summary.broken), (1, 1));
    let samples = recorder.snapshotter().snapshot().into_vec();
    assert_eq!(
        metric(&samples, VERIFICATIONS_METRIC, Some("intact")),
        Some(1.0)
    );
    assert_eq!(
        metric(&samples, VERIFICATIONS_METRIC, Some("broken")),
        Some(1.0)
    );
    assert_eq!(metric(&samples, BROKEN_TENANTS_METRIC, None), Some(1.0));
    let verdict = ChainVerification::new(log).verify_tenant(&tampered).await?;
    assert_eq!(
        verdict,
        TenantVerification::Broken(AuditChain::Main, ChainBreak::Payload { seq: 2 })
    );
    Ok(())
}

const COPY_FIRST_ENTRY_WITH_VERSION: &str = "INSERT INTO baukit_audit_entries \
     (tenant_id, seq, occurred_at, data_class, event_type, event_version, subject, payload, \
      payload_digest, prev_hash, hash) \
     SELECT tenant_id, 2, occurred_at, data_class, event_type, $1, subject, payload, \
      payload_digest, hash, hash FROM baukit_audit_entries WHERE tenant_id = 'tenant-a' AND seq = 1";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn event_version_column_holds_exactly_the_u32_range() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = tenant("tenant-a")?;
    log.append(&tenant, &login(subject()), Timestamp::now())
        .await?;

    for rejected in [0_i64, i64::from(u32::MAX) + 1] {
        let error = sqlx::query(COPY_FIRST_ENTRY_WITH_VERSION)
            .bind(rejected)
            .execute(&pool)
            .await
            .err()
            .ok_or_else(|| format!("event_version {rejected} was stored"))?;
        let code = error
            .as_database_error()
            .and_then(|database| database.code())
            .ok_or("no SQLSTATE")?;
        assert_eq!(code, "23514", "event_version {rejected}");
    }

    sqlx::query(COPY_FIRST_ENTRY_WITH_VERSION)
        .bind(i64::from(u32::MAX))
        .execute(&pool)
        .await?;
    let entries = log.entries(&tenant, AuditChain::Main, 1, 10).await?;
    let versions: Vec<u32> = entries.iter().map(|entry| entry.event_version).collect();
    assert_eq!(versions, [u32::MAX]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn rerunning_the_migration_keeps_entries_and_guards() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = fixture().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = tenant("tenant-a")?;
    log.append(&tenant, &login(subject()), Timestamp::now())
        .await?;

    sqlx::raw_sql(baukit_audit::POSTGRES_MIGRATION_SQL)
        .execute(&pool)
        .await?;

    let error = sqlx::query("DELETE FROM baukit_audit_entries WHERE seq = 1")
        .execute(&pool)
        .await
        .err()
        .ok_or("the rerun dropped the entry guard")?;
    let code = error
        .as_database_error()
        .and_then(|database| database.code())
        .ok_or("no SQLSTATE")?;
    assert_eq!(code, "42501");
    log.append(&tenant, &login(subject()), Timestamp::now())
        .await?;
    assert_eq!(intact_count(&log, &tenant).await?, 2);
    Ok(())
}
