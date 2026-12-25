//! What the default retention keeps of billing and consent entries.
//! `adapter_vs_fake.rs` holds the PostgreSQL adapter equal to the log used here.
use baukit_audit::{
    Actor, AuditChain, AuditEvent, AuditLog as _, BillingChange, BillingReference, Code,
    ConsentChange, MemoryAuditLog, RetentionPolicy, SubjectRef, TenantId,
};
use jiff::Timestamp;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Chain {
    log: MemoryAuditLog,
    tenant: TenantId,
}

impl Chain {
    fn new() -> Result<Self, baukit_audit::AuditError> {
        Ok(Self {
            log: MemoryAuditLog::new(),
            tenant: TenantId::new("tenant-a")?,
        })
    }

    async fn append(&self, event: AuditEvent, at: &str) -> TestResult {
        self.log.append(&self.tenant, &event, at.parse()?).await?;
        Ok(())
    }

    /// The entries of `chain` that still have their payload after retention ran at `now`.
    async fn readable(
        &self,
        chain: AuditChain,
        now: &str,
    ) -> Result<Vec<u64>, Box<dyn std::error::Error>> {
        let now: Timestamp = now.parse()?;
        self.log
            .apply_retention(&self.tenant, &RetentionPolicy::default(), now)
            .await?;
        let entries = self.log.entries(&self.tenant, chain, 0, u32::MAX).await?;
        Ok(entries
            .iter()
            .filter(|entry| entry.payload.is_some())
            .map(|entry| entry.seq)
            .collect())
    }
}

fn person(id: u128) -> SubjectRef {
    SubjectRef::from_uuid(Uuid::from_u128(id))
}

fn sale(subject: SubjectRef) -> Result<AuditEvent, baukit_audit::AuditError> {
    Ok(AuditEvent::BillingChanged {
        subject,
        change: BillingChange::Purchased,
        reference: BillingReference::new("INV-2026-0001")?,
    })
}

fn consent(
    subject: SubjectRef,
    purpose: &str,
    change: ConsentChange,
) -> Result<AuditEvent, baukit_audit::AuditError> {
    Ok(AuditEvent::ConsentChanged {
        subject,
        purpose: Code::new(purpose)?,
        policy_version: Code::new("v1")?,
        change,
        given_at: None,
    })
}

const fn erased(subject: SubjectRef) -> AuditEvent {
    AuditEvent::SubjectErased {
        actor: Actor::Subject(subject),
        subject,
        request_id: Uuid::nil(),
    }
}

#[tokio::test]
async fn a_purchase_stays_until_ten_years_after_its_year() -> TestResult {
    let chain = Chain::new()?;
    chain
        .append(sale(person(1))?, "2026-03-01T12:00:00Z")
        .await?;
    chain
        .append(erased(person(1)), "2026-04-01T00:00:00Z")
        .await?;
    assert_eq!(
        chain
            .readable(AuditChain::Billing, "2036-12-31T23:59:59Z")
            .await?,
        [1]
    );
    assert!(
        chain
            .readable(AuditChain::Billing, "2037-01-01T00:00:00Z")
            .await?
            .is_empty()
    );
    for name in AuditChain::ALL {
        assert!(
            chain
                .log
                .entries(&chain.tenant, name, 0, 10)
                .await?
                .is_empty()
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_sale_on_new_years_eve_counts_for_the_next_year() -> TestResult {
    let chain = Chain::new()?;
    chain
        .append(sale(person(1))?, "2026-12-31T23:30:00Z")
        .await?;
    assert_eq!(
        chain
            .readable(AuditChain::Billing, "2037-12-31T23:59:59Z")
            .await?,
        [1]
    );
    assert!(
        chain
            .readable(AuditChain::Billing, "2038-01-01T00:00:00Z")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_consent_stays_while_active_and_three_years_after_its_withdrawal() -> TestResult {
    let chain = Chain::new()?;
    let (alice, bob) = (person(1), person(2));
    chain
        .append(
            consent(alice, "analytics", ConsentChange::Granted)?,
            "2021-06-01T00:00:00Z",
        )
        .await?;
    chain
        .append(
            consent(bob, "analytics", ConsentChange::Withdrawn)?,
            "2021-06-02T00:00:00Z",
        )
        .await?;
    chain
        .append(
            consent(alice, "sale", ConsentChange::Withdrawn)?,
            "2021-06-03T00:00:00Z",
        )
        .await?;
    assert_eq!(
        chain
            .readable(AuditChain::Consent, "2026-05-31T00:00:00Z")
            .await?,
        [1]
    );

    chain
        .append(
            consent(alice, "analytics", ConsentChange::Withdrawn)?,
            "2026-06-01T00:00:00Z",
        )
        .await?;
    assert_eq!(
        chain
            .readable(AuditChain::Consent, "2029-06-01T00:00:00Z")
            .await?,
        [1, 4]
    );
    assert!(
        chain
            .readable(AuditChain::Consent, "2029-06-02T00:00:00Z")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn an_erasure_ends_a_consent_without_a_withdrawal() -> TestResult {
    let chain = Chain::new()?;
    chain
        .append(
            consent(person(1), "analytics", ConsentChange::Granted)?,
            "2021-06-01T00:00:00Z",
        )
        .await?;
    chain
        .append(
            consent(person(2), "analytics", ConsentChange::Granted)?,
            "2021-06-01T00:00:00Z",
        )
        .await?;
    chain
        .append(erased(person(1)), "2026-06-01T00:00:00Z")
        .await?;
    assert_eq!(
        chain
            .readable(AuditChain::Consent, "2028-01-01T00:00:00Z")
            .await?,
        [1, 2]
    );
    assert!(
        chain
            .log
            .entries(&chain.tenant, AuditChain::Main, 0, 10)
            .await?
            .is_empty(),
        "the erasure itself left the main chain after 400 days"
    );
    assert_eq!(
        chain
            .readable(AuditChain::Consent, "2029-06-01T00:00:00Z")
            .await?,
        [1, 2]
    );
    assert_eq!(
        chain
            .readable(AuditChain::Consent, "2029-06-02T00:00:00Z")
            .await?,
        [2]
    );
    Ok(())
}
