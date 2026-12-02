//! `PostgresConsentStore` against PostgreSQL, with the audit chain in the same transaction.
use std::error::Error;

use baukit_audit::{AuditLog as _, PostgresAuditEvents, PostgresAuditLog, TenantId};
use baukit_data_subject::consent::{
    CONSENT_MIGRATION_SQL, ConsentChange, ConsentDecision, ConsentSource, ConsentStore,
    PolicyVersion, PostgresConsentStore, Purpose, erase_consents,
};
use jiff::Timestamp;
use sqlx::PgPool;

async fn database() -> Result<(baukit_test::PostgresTestContainer, PgPool), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(baukit_audit::POSTGRES_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    sqlx::raw_sql(CONSENT_MIGRATION_SQL).execute(&pool).await?;
    Ok((container, pool))
}

fn change(purpose: &str, decision: ConsentDecision) -> Result<ConsentChange, Box<dyn Error>> {
    Ok(ConsentChange {
        purpose: Purpose::new(purpose)?,
        decision,
        policy_version: PolicyVersion::new("2026-12")?,
        source: ConsentSource::User,
    })
}

fn at(second: i64) -> Result<Timestamp, Box<dyn Error>> {
    Ok(Timestamp::from_second(1_767_225_600 + second)?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn history_is_scoped_to_the_account_and_audited() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let tenant = TenantId::new("tenant-a")?;
    let store = PostgresConsentStore::new(pool.clone())
        .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant.clone()));
    store
        .record(
            "alice",
            &[
                change("analytics", ConsentDecision::Granted)?,
                change("sale", ConsentDecision::Withdrawn)?,
            ],
            at(1)?,
        )
        .await?;
    store
        .record(
            "bob",
            &[change("analytics", ConsentDecision::Withdrawn)?],
            at(2)?,
        )
        .await?;

    let alice = store.history("alice").await?;
    assert_eq!(alice.len(), 2);
    assert_eq!(alice[0].purpose.as_str(), "analytics");
    assert_eq!(alice[0].decision, ConsentDecision::Granted);
    assert_eq!(alice[0].recorded_at, at(1)?);
    assert_eq!(alice[1].purpose.as_str(), "sale");
    let bob = store.history("bob").await?;
    assert_eq!(bob.len(), 1);
    assert_eq!(bob[0].decision, ConsentDecision::Withdrawn);
    assert!(store.history("carol").await?.is_empty());

    let log = PostgresAuditLog::new(pool.clone());
    let entries = log.entries(&tenant, 0, 10).await?;
    let types: Vec<_> = entries
        .iter()
        .map(|entry| entry.event_type.as_str())
        .collect();
    assert_eq!(types, ["consent_changed"; 3]);
    let alice_ref = log.pseudonym(&tenant, "alice").await?;
    assert_eq!(entries[0].subject, Some(alice_ref));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn records_cannot_be_updated_or_truncated() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    store
        .record(
            "alice",
            &[change("analytics", ConsentDecision::Granted)?],
            at(1)?,
        )
        .await?;
    let update =
        sqlx::query("UPDATE consent_records SET decision = 'withdrawn' WHERE account = $1")
            .bind("alice")
            .execute(&pool)
            .await;
    assert!(update.is_err());
    let truncate = sqlx::query("TRUNCATE consent_records").execute(&pool).await;
    assert!(truncate.is_err());
    let invalid = sqlx::query(
        "INSERT INTO consent_records (account, purpose, decision, policy_version, source, recorded_at) \
         VALUES ('alice', 'Jane Doe', 'granted', 'v1', 'user', now())",
    )
    .execute(&pool)
    .await;
    assert!(invalid.is_err());
    assert_eq!(
        store.history("alice").await?[0].decision,
        ConsentDecision::Granted
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn erasure_deletes_only_the_account_records() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    store
        .record(
            "alice",
            &[
                change("analytics", ConsentDecision::Granted)?,
                change("sale", ConsentDecision::Granted)?,
            ],
            at(1)?,
        )
        .await?;
    store
        .record(
            "bob",
            &[change("analytics", ConsentDecision::Granted)?],
            at(1)?,
        )
        .await?;
    let mut connection = pool.acquire().await?;
    assert_eq!(erase_consents(&mut connection, "alice").await?, 2);
    assert!(store.history("alice").await?.is_empty());
    assert_eq!(store.history("bob").await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_failed_audit_append_rolls_back_the_record() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let tenant = TenantId::new("tenant-a")?;
    let store = PostgresConsentStore::new(pool.clone())
        .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant));
    sqlx::raw_sql("DROP TABLE baukit_audit_subjects CASCADE")
        .execute(&pool)
        .await?;
    let result = store
        .record(
            "alice",
            &[change("analytics", ConsentDecision::Granted)?],
            at(1)?,
        )
        .await;
    assert!(result.is_err());
    assert!(store.history("alice").await?.is_empty());
    Ok(())
}
