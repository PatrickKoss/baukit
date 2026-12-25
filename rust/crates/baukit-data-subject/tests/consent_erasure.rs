//! What the audit log can prove about a consent after its account is erased.
use std::error::Error;

use baukit_audit::{
    AuditAction, AuditEvent, AuditEvents as _, AuditLog as _, BillingChange, BillingReference,
    ChangedBilling, ConsentChange as AuditConsentChange, PostgresAuditEvents, PostgresAuditLog,
    RetentionPolicy, TenantId, TransactionalAuditEvents as _,
};
use baukit_data_subject::consent::{
    CONSENT_MIGRATION_SQL, ConsentChange, ConsentDecision, ConsentSource, ConsentStore as _,
    PolicyVersion, PostgresConsentStore, Purpose, withdraw_and_erase_consents,
};
use jiff::Timestamp;
use sqlx::PgPool;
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
        self.consents
            .record(account, &[change(purpose, decision)?], at)
            .await?;
        Ok(())
    }

    async fn decisions(&self) -> Result<Vec<Decision>, TestError> {
        let entries = self.log.entries(&self.tenant, 0, PAGE).await?;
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
        let entries = self.log.entries(&self.tenant, 0, PAGE).await?;
        Ok(entries
            .iter()
            .filter(|entry| matches!(entry.event(), Some(AuditEvent::BillingChanged { .. })))
            .count())
    }

    async fn erase(&self, account: &str, at: Timestamp) -> Result<u64, TestError> {
        let mut transaction = self.pool.begin().await?;
        let deleted =
            withdraw_and_erase_consents(&mut transaction, &self.audit, account, at).await?;
        let erasure = AuditAction::SubjectErased {
            account,
            request_id: Uuid::now_v7(),
            by_subject: true,
        };
        self.audit.record_in(&mut transaction, erasure, at).await?;
        transaction.commit().await?;
        Ok(deleted)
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
