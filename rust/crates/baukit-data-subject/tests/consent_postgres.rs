//! `PostgresConsentStore` against PostgreSQL, with the audit chain in the same transaction.
use baukit_audit::{
    AuditAction, AuditChain, AuditError, AuditEvents, AuditLog as _, PostgresAuditEvents,
    PostgresAuditLog, TenantId, TransactionalAuditEvents,
};
use std::collections::BTreeSet;
use std::error::Error;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL;
use baukit_data_subject::consent::{
    CONSENT_MIGRATION_SQL, ConsentChange, ConsentDecision, ConsentError, ConsentPolicy,
    ConsentService, ConsentSource, ConsentStore, PolicyVersion, PostgresConsentStore, Purpose,
    consent_permits, consent_permitted_subjects, erase_consents, lock_consents, try_lock_consents,
};
use baukit_erasure::{
    ErasureError, PostgresErasureStore, WriteFence, test_support::started_hash_keys,
    with_system_writes, with_write_fence,
};
use baukit_test::TraceCapture;
use jiff::{SignedDuration, Timestamp};
use sqlx::{Connection as _, PgConnection, PgPool};

const LOCK_WAIT: Duration = Duration::from_millis(500);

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
    with_system_writes(store.record(
        "alice",
        &[
            change("analytics", ConsentDecision::Granted)?,
            change("sale", ConsentDecision::Withdrawn)?,
        ],
        at(1)?,
    ))
    .await?;
    with_system_writes(store.record(
        "bob",
        &[change("analytics", ConsentDecision::Withdrawn)?],
        at(2)?,
    ))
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
    let entries = log.entries(&tenant, AuditChain::Consent, 0, 10).await?;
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
    with_system_writes(store.record(
        "alice",
        &[change("analytics", ConsentDecision::Granted)?],
        at(1)?,
    ))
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
async fn a_product_that_locks_the_consents_holds_back_a_withdrawal() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    let mut holder = pool.begin().await?;
    lock_consents(&mut holder, "alice").await?;

    let mut other = pool.begin().await?;
    assert!(!try_lock_consents(&mut other, "alice").await?);
    assert!(try_lock_consents(&mut other, "bob").await?);
    other.rollback().await?;

    let withdrawal = [change("analytics", ConsentDecision::Withdrawn)?];
    let mut recorded = pin!(with_system_writes(store.record(
        "alice",
        &withdrawal,
        at(1)?
    )));
    let waited = tokio::time::timeout(LOCK_WAIT, &mut recorded).await;
    assert!(waited.is_err(), "the withdrawal did not wait: {waited:?}");
    assert!(store.history("alice").await?.is_empty());

    holder.commit().await?;
    recorded.await?;
    assert_eq!(store.history("alice").await?.len(), 1);
    let mut next = pool.begin().await?;
    assert!(try_lock_consents(&mut next, "alice").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn erasure_deletes_only_the_account_records() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    with_system_writes(store.record(
        "alice",
        &[
            change("analytics", ConsentDecision::Granted)?,
            change("sale", ConsentDecision::Granted)?,
        ],
        at(1)?,
    ))
    .await?;
    with_system_writes(store.record(
        "bob",
        &[change("analytics", ConsentDecision::Granted)?],
        at(1)?,
    ))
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
    let result = with_system_writes(store.record(
        "alice",
        &[change("analytics", ConsentDecision::Granted)?],
        at(1)?,
    ))
    .await;
    assert!(result.is_err());
    assert!(store.history("alice").await?.is_empty());
    Ok(())
}

const CONCURRENT_SIGNALS: usize = 8;

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_gpc_signals_store_one_withdrawal_and_one_audit_entry()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let tenant = TenantId::new("tenant-a")?;
    let sale = Purpose::new("sale")?;
    let policy = ConsentPolicy::new(
        PolicyVersion::new("2026-12")?,
        BTreeSet::from([sale.clone()]),
        BTreeSet::new(),
        BTreeSet::from([sale]),
    )?;
    let service = ConsentService::new(
        PostgresConsentStore::new(pool.clone())
            .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant.clone())),
        policy,
    );
    let now = at(1)?;
    let signals: Vec<_> = (0..CONCURRENT_SIGNALS)
        .map(|_| {
            let service = service.clone();
            tokio::spawn(with_system_writes(async move {
                service.honour_global_privacy_control("alice", now).await
            }))
        })
        .collect();
    let mut appended = 0;
    for signal in signals {
        appended += signal.await??;
    }

    assert_eq!(appended, 1);
    let history = service.history("alice").await?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].decision, ConsentDecision::Withdrawn);
    assert_eq!(history[0].source, ConsentSource::GlobalPrivacyControl);
    let entries = PostgresAuditLog::new(pool.clone())
        .entries(&tenant, AuditChain::Consent, 0, 10)
        .await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].event_type.as_str(), "consent_changed");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_repeated_decision_is_not_stored_again() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    let grant = [change("analytics", ConsentDecision::Granted)?];
    assert_eq!(
        with_system_writes(store.record("alice", &grant, at(1)?)).await?,
        1
    );
    assert_eq!(
        with_system_writes(store.record("alice", &grant, at(2)?)).await?,
        0
    );
    let withdraw = [change("analytics", ConsentDecision::Withdrawn)?];
    assert_eq!(
        with_system_writes(store.record("alice", &withdraw, at(3)?)).await?,
        1
    );
    assert_eq!(
        with_system_writes(store.record("alice", &grant, at(4)?)).await?,
        1
    );
    assert_eq!(store.history("alice").await?.len(), 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_check_reads_the_callers_transaction() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let store = PostgresConsentStore::new(pool.clone());
    let health = Purpose::new("health")?;
    let exempt = Purpose::new("login")?;
    let policy = ConsentPolicy::new(
        PolicyVersion::new("2026-12")?,
        BTreeSet::from([health.clone(), exempt.clone()]),
        BTreeSet::from([exempt.clone()]),
        BTreeSet::new(),
    )?;
    let grant = change("health", ConsentDecision::Granted)?;
    for account in ["alice", "bob"] {
        with_system_writes(store.record(account, std::slice::from_ref(&grant), at(1)?)).await?;
    }
    with_system_writes(store.record(
        "bob-2",
        &[change("health", ConsentDecision::Withdrawn)?],
        at(2)?,
    ))
    .await?;

    let mut transaction = pool.begin().await?;
    assert!(consent_permits(&mut transaction, &policy, &health, &["alice"]).await?);
    assert!(!consent_permits(&mut transaction, &policy, &health, &["bob", "bob-2"]).await?);
    assert!(!consent_permits(&mut transaction, &policy, &health, &[]).await?);
    assert!(consent_permits(&mut transaction, &policy, &exempt, &[]).await?);
    let people = [(1, "alice"), (2, "bob"), (2, "bob-2"), (3, "carol")];
    assert_eq!(
        consent_permitted_subjects(&mut transaction, &policy, &health, &people).await?,
        BTreeSet::from([1])
    );
    erase_consents(&mut transaction, "alice").await?;
    assert!(!consent_permits(&mut transaction, &policy, &health, &["alice"]).await?);
    transaction.rollback().await?;
    let mut connection = pool.acquire().await?;
    assert!(consent_permits(&mut connection, &policy, &health, &["alice"]).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_decision_after_the_erasure_stores_nothing() -> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    for migration in [
        baukit_jobs::POSTGRES_MIGRATION_SQL,
        baukit_erasure::POSTGRES_MIGRATION_SQL,
        baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
        DATA_KEYS_MIGRATION_SQL,
        baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let erasures = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
    let store = PostgresConsentStore::new(pool.clone());
    let changes = [change("analytics", ConsentDecision::Granted)?];
    let login = Timestamp::now() - SignedDuration::from_mins(5);
    let request = || {
        with_write_fence(
            WriteFence::new(erasures.clone(), "alice", Some(login)),
            store.record("alice", &changes, login),
        )
    };
    assert_eq!(request().await?, 1);

    let mut erasure = pool.begin().await?;
    erasures.fence_subject(&mut erasure, "alice").await?;
    erase_consents(&mut erasure, "alice").await?;
    erasure.commit().await?;

    let refused = request().await;
    let Err(ConsentError::Store(error)) = refused else {
        return Err(format!("the late decision was not refused: {refused:?}").into());
    };
    assert!(matches!(
        error.downcast_ref(),
        Some(ErasureError::ProfileErased)
    ));
    assert!(store.history("alice").await?.is_empty());
    Ok(())
}

/// Loses its entry to a database error and reports success.
struct SilentAudit;

impl AuditEvents for SilentAudit {
    async fn record(&self, _: AuditAction<'_>, _: Timestamp) -> Result<(), AuditError> {
        Ok(())
    }
}

impl TransactionalAuditEvents for SilentAudit {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        _: AuditAction<'_>,
        _: Timestamp,
    ) -> Result<(), AuditError> {
        let failed = sqlx::query("SELECT 1 / 0").execute(connection).await;
        assert!(failed.is_err());
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_withdrawal_lost_to_a_hidden_audit_error_is_not_reported_as_saved()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let withdrawal = [change("analytics", ConsentDecision::Withdrawn)?];
    let store = PostgresConsentStore::new(pool);
    let silent = store.clone().with_audit_events(SilentAudit);
    let recorded = with_system_writes(silent.record("alice", &withdrawal, at(1)?)).await;
    assert!(store.history("alice").await?.is_empty());
    assert!(
        matches!(recorded, Err(ConsentError::Store(_))),
        "{recorded:?}"
    );
    assert_eq!(
        with_system_writes(store.record("alice", &withdrawal, at(2)?)).await?,
        1
    );
    Ok(())
}

/// Ends the transaction and reports success.
/// The names of the hooks that a warning blames.
fn blamed(capture: &TraceCapture) -> Vec<String> {
    capture
        .log_lines()
        .iter()
        .filter_map(|line| Some(line.get("hook")?.as_str()?.to_owned()))
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum EndingAudit {
    /// Through a nested `begin` that a timeout dropped.
    DroppedBegin,
    Sql(&'static str),
}

impl AuditEvents for EndingAudit {
    async fn record(&self, _: AuditAction<'_>, _: Timestamp) -> Result<(), AuditError> {
        Ok(())
    }
}

impl TransactionalAuditEvents for EndingAudit {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        _: AuditAction<'_>,
        _: Timestamp,
    ) -> Result<(), AuditError> {
        if let Self::Sql(sql) = self {
            sqlx::raw_sql(*sql).execute(connection).await?;
            return Ok(());
        }
        let mut context = Context::from_waker(Waker::noop());
        while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
            assert!(answered.is_ok());
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_change_is_stored_when_the_audit_sink_ended_the_transaction()
-> Result<(), Box<dyn Error>> {
    let (_container, pool) = database().await?;
    let changes = [
        change("analytics", ConsentDecision::Granted)?,
        change("health", ConsentDecision::Granted)?,
    ];
    let store = PostgresConsentStore::new(pool);
    for audit in [
        EndingAudit::DroppedBegin,
        EndingAudit::Sql("ROLLBACK"),
        EndingAudit::Sql("ROLLBACK; BEGIN"),
    ] {
        let ending = store.clone().with_audit_events(audit);
        let capture = TraceCapture::install();
        let recorded = with_system_writes(ending.record("alice", &changes, at(1)?)).await;
        assert_eq!(blamed(&capture), ["TransactionalAuditEvents::record_in"]);
        assert!(
            matches!(recorded, Err(ConsentError::Store(_))),
            "{audit:?}: {recorded:?}"
        );
        assert_eq!(store.history("alice").await?.len(), 0, "{audit:?}");
    }
    assert_eq!(
        with_system_writes(store.record("alice", &changes, at(2)?)).await?,
        2
    );

    let committing = store.clone().with_audit_events(EndingAudit::Sql("COMMIT"));
    let recorded = with_system_writes(committing.record("bob", &changes, at(3)?)).await;
    assert!(
        matches!(recorded, Err(ConsentError::Store(_))),
        "{recorded:?}"
    );
    assert_eq!(
        store.history("bob").await?.len(),
        1,
        "the change before the COMMIT is stored, no later one is"
    );
    Ok(())
}
