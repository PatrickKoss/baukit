//! What the audit log can prove about a consent after its account is erased.
use std::error::Error;

use baukit_audit::{
    AuditAction, AuditChain, AuditEvent, AuditEvents as _, AuditLog as _, BillingChange,
    BillingReference, ChainVerification, ChangedBilling, ConsentChange as AuditConsentChange,
    PostgresAuditEvents, PostgresAuditLog, RetentionPolicy, TenantId, TenantVerification,
    TransactionalAuditEvents as _,
};
use baukit_data_subject::consent::{
    CONSENT_MIGRATION_SQL, ConsentChange, ConsentDecision, ConsentSource, ConsentStore as _,
    PolicyVersion, PostgresConsentStore, Purpose, erase_consents, withdraw_and_erase_consents,
};
use baukit_erasure::with_system_writes;
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const PAGE: u32 = 100;

struct Fixture {
    _container: baukit_test::PostgresTestContainer,
    pool: PgPool,
    tenant: TenantId,
    log: PostgresAuditLog,
    audit: PostgresAuditEvents,
    consents: PostgresConsentStore<PostgresAuditEvents>,
}

async fn fixture() -> Result<Fixture, TestError> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [baukit_audit::POSTGRES_MIGRATION_SQL, CONSENT_MIGRATION_SQL] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let tenant = TenantId::new("notes")?;
    let audit = PostgresAuditEvents::new(pool.clone(), tenant.clone());
    Ok(Fixture {
        _container: container,
        log: PostgresAuditLog::new(pool.clone()),
        consents: PostgresConsentStore::new(pool.clone()).with_audit_events(audit.clone()),
        audit,
        tenant,
        pool,
    })
}

fn change(purpose: &str, decision: ConsentDecision) -> Result<ConsentChange, TestError> {
    Ok(ConsentChange {
        purpose: Purpose::new(purpose)?,
        decision,
        policy_version: PolicyVersion::new("v1")?,
        source: ConsentSource::User,
    })
}

type Decision = (String, AuditConsentChange, Option<Timestamp>);

impl Fixture {
    async fn decide(
        &self,
        account: &str,
        purpose: &str,
        decision: ConsentDecision,
        at: Timestamp,
    ) -> Result<(), TestError> {
        let changes = [change(purpose, decision)?];
        with_system_writes(self.consents.record(account, &changes, at)).await?;
        Ok(())
    }

    async fn decisions(&self) -> Result<Vec<Decision>, TestError> {
        let entries = self
            .log
            .entries(&self.tenant, AuditChain::Consent, 0, PAGE)
            .await?;
        Ok(entries
            .iter()
            .filter_map(|entry| match entry.event()? {
                AuditEvent::ConsentChanged {
                    purpose,
                    change,
                    given_at,
                    ..
                } => Some((purpose.as_str().to_owned(), change, given_at)),
                _ => None,
            })
            .collect())
    }

    async fn sales(&self) -> Result<usize, TestError> {
        let entries = self
            .log
            .entries(&self.tenant, AuditChain::Billing, 0, PAGE)
            .await?;
        Ok(entries
            .iter()
            .filter(|entry| matches!(entry.event(), Some(AuditEvent::BillingChanged { .. })))
            .count())
    }

    async fn erase(&self, account: &str, at: Timestamp) -> Result<u64, TestError> {
        let mut transaction = self.pool.begin().await?;
        let deleted =
            withdraw_and_erase_consents(&mut transaction, &self.audit, account, at).await?;
        self.record_erasure(&mut transaction, account, at).await?;
        transaction.commit().await?;
        Ok(deleted)
    }

    async fn erase_without_withdrawal(
        &self,
        account: &str,
        at: Timestamp,
    ) -> Result<(), TestError> {
        let mut transaction = self.pool.begin().await?;
        erase_consents(&mut transaction, account).await?;
        self.record_erasure(&mut transaction, account, at).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn record_erasure(
        &self,
        connection: &mut PgConnection,
        account: &str,
        at: Timestamp,
    ) -> Result<(), TestError> {
        let erasure = AuditAction::SubjectErased {
            account,
            request_id: Uuid::now_v7(),
            by_subject: true,
        };
        self.audit.record_in(connection, erasure, at).await?;
        Ok(())
    }

    async fn retain(&self, now: Timestamp) -> Result<(), TestError> {
        self.log
            .apply_retention(&self.tenant, &RetentionPolicy::default(), now)
            .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_withdrawal_says_when_the_consent_was_given() -> Result<(), TestError> {
    let fixture = fixture().await?;
    let (given, withdrawn): (Timestamp, Timestamp) = (
        "2021-06-01T08:00:00Z".parse()?,
        "2026-06-01T08:00:00Z".parse()?,
    );
    for (decision, at) in [
        (ConsentDecision::Withdrawn, "2021-05-01T08:00:00Z".parse()?),
        (ConsentDecision::Granted, given),
        (ConsentDecision::Withdrawn, withdrawn),
    ] {
        fixture.decide("alice", "analytics", decision, at).await?;
    }
    let analytics = "analytics".to_owned();
    assert_eq!(
        fixture.decisions().await?,
        [
            (analytics.clone(), AuditConsentChange::Withdrawn, None),
            (analytics.clone(), AuditConsentChange::Granted, None),
            (analytics, AuditConsentChange::Withdrawn, Some(given)),
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_withdraws_active_consents_and_keeps_the_proof_and_the_sale()
-> Result<(), TestError> {
    let fixture = fixture().await?;
    let given: Timestamp = "2021-06-01T08:00:00Z".parse()?;
    let erased: Timestamp = "2026-06-01T08:00:00Z".parse()?;
    fixture
        .decide("alice", "analytics", ConsentDecision::Granted, given)
        .await?;
    fixture
        .decide("alice", "sale", ConsentDecision::Withdrawn, given)
        .await?;
    fixture
        .decide("bob", "analytics", ConsentDecision::Granted, given)
        .await?;
    let sale = AuditAction::BillingChanged(ChangedBilling {
        account: "alice",
        change: BillingChange::Purchased,
        reference: &BillingReference::new("INV-2026-0001")?,
    });
    fixture
        .audit
        .record(sale, "2026-03-01T08:00:00Z".parse()?)
        .await?;

    assert_eq!(fixture.erase("alice", erased).await?, 2);
    assert_eq!(fixture.erase("alice", erased).await?, 0);

    let analytics = "analytics".to_owned();
    let given_twice = [
        (analytics.clone(), AuditConsentChange::Granted, None),
        (analytics.clone(), AuditConsentChange::Granted, None),
    ];
    let withdrawal = (analytics, AuditConsentChange::Withdrawn, Some(given));
    fixture.retain("2029-05-31T08:00:00Z".parse()?).await?;
    let [alice, bob] = given_twice;
    assert_eq!(
        fixture.decisions().await?,
        [alice, bob.clone(), withdrawal],
        "the withdrawn sale consent of 2021 is gone, the proof stays for 3 years"
    );
    assert_eq!(fixture.sales().await?, 1);
    let linked: Vec<String> = sqlx::query_scalar("SELECT external_id FROM baukit_audit_subjects")
        .fetch_all(&fixture.pool)
        .await?;
    assert_eq!(linked, ["bob"]);

    fixture.retain("2036-12-31T12:00:00Z".parse()?).await?;
    assert_eq!(fixture.decisions().await?, std::slice::from_ref(&bob));
    assert_eq!(fixture.sales().await?, 1);
    fixture.retain("2037-01-01T12:00:00Z".parse()?).await?;
    assert_eq!(fixture.decisions().await?, [bob]);
    assert_eq!(fixture.sales().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rolled_back_erasure_keeps_the_consent() -> Result<(), TestError> {
    let fixture = fixture().await?;
    let given: Timestamp = "2026-06-01T08:00:00Z".parse()?;
    fixture
        .decide("alice", "analytics", ConsentDecision::Granted, given)
        .await?;
    let mut transaction = fixture.pool.begin().await?;
    withdraw_and_erase_consents(&mut transaction, &fixture.audit, "alice", given).await?;
    transaction.rollback().await?;
    assert_eq!(fixture.consents.history("alice").await?.len(), 1);
    assert_eq!(fixture.decisions().await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn erasures_and_consent_changes_at_the_same_time_do_not_block_each_other()
-> Result<(), TestError> {
    const ROUNDS: u64 = 25;
    const ENTRIES_PER_ROUND: u64 = 8;

    let fixture = fixture().await?;
    let now: Timestamp = "2026-06-01T08:00:00Z".parse()?;
    for round in 0..ROUNDS {
        let [alice, bob, carol] = ["alice", "bob", "carol"].map(|name| format!("{name}-{round}"));
        for account in [&alice, &bob] {
            fixture
                .decide(account, "analytics", ConsentDecision::Granted, now)
                .await?;
        }
        tokio::try_join!(
            fixture.erase(&alice, now),
            fixture.erase_without_withdrawal(&bob, now),
            fixture.decide(&carol, "analytics", ConsentDecision::Granted, now),
        )?;
    }
    let verified = ChainVerification::new(fixture.log.clone())
        .verify_tenant(&fixture.tenant)
        .await?;
    assert_eq!(
        verified,
        TenantVerification::Intact(ROUNDS * ENTRIES_PER_ROUND)
    );
    Ok(())
}
