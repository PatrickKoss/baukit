//! Tests of the three chains of a tenant together.
use std::{error::Error, path::PathBuf};

use baukit_audit::{
    Actor, AuditChain, AuditEvent, AuditLog, BillingChange, BillingReference, ChainVerification,
    Code, ConsentChange, DataClass, EntryHeader, GENESIS, LoginMethod, MemoryAuditLog, Outcome,
    PostgresAuditLog, RetentionPolicy, SubjectRef, TenantId, TenantVerification,
    append_in_transaction, chain_hash, payload_digest,
};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const PAGE: u32 = 100;

async fn database() -> Result<(baukit_test::PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let container = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    Ok((container, pool))
}

fn person(id: u128) -> SubjectRef {
    SubjectRef::from_uuid(Uuid::from_u128(id))
}

const fn login(subject: SubjectRef) -> AuditEvent {
    AuditEvent::Login {
        subject,
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

const fn erased(subject: SubjectRef) -> AuditEvent {
    AuditEvent::SubjectErased {
        actor: Actor::Subject(subject),
        subject,
        request_id: Uuid::nil(),
    }
}

fn consent(subject: SubjectRef, change: ConsentChange) -> Result<AuditEvent, TestError> {
    Ok(AuditEvent::ConsentChanged {
        subject,
        purpose: Code::new("analytics")?,
        policy_version: Code::new("v1")?,
        change,
        given_at: None,
    })
}

fn sale(subject: SubjectRef) -> Result<AuditEvent, TestError> {
    Ok(AuditEvent::BillingChanged {
        subject,
        change: BillingChange::Purchased,
        reference: BillingReference::new("INV-2026-0001")?,
    })
}

/// The type of each entry of a chain, and whether it still has its payload.
async fn kept<L: AuditLog>(
    log: &L,
    tenant: &TenantId,
    chain: AuditChain,
) -> Result<Vec<(String, bool)>, TestError> {
    let entries = log.entries(tenant, chain, 0, PAGE).await?;
    Ok(entries
        .into_iter()
        .map(|entry| (entry.event_type, entry.payload.is_some()))
        .collect())
}

fn readable(event_type: &str) -> (String, bool) {
    (event_type.to_owned(), true)
}

async fn verify<L: AuditLog + Clone>(log: &L, tenant: &TenantId) -> Result<u64, TestError> {
    match ChainVerification::new(log.clone())
        .verify_tenant(tenant)
        .await?
    {
        TenantVerification::Intact(entries) => Ok(entries),
        TenantVerification::Broken(chain, at) => Err(format!("{}: {at}", chain.as_str()).into()),
    }
}

async fn logins_go_while_a_consent_and_a_sale_stay<L: AuditLog + Clone>(
    log: L,
) -> Result<(), TestError> {
    let (tenant, other) = (TenantId::new("tenant-a")?, TenantId::new("tenant-b")?);
    let year_one: Timestamp = "2026-01-10T08:00:00Z".parse()?;
    let alice = person(1);
    log.append(&tenant, &consent(alice, ConsentChange::Granted)?, year_one)
        .await?;
    log.append(&tenant, &sale(alice)?, year_one).await?;
    log.append(&other, &sale(person(2))?, year_one).await?;
    for at in ["2026-02-01T08:00:00Z", "2027-02-01T08:00:00Z"] {
        log.append(&tenant, &login(alice), at.parse()?).await?;
    }
    assert_eq!(
        log.tenants(None, PAGE).await?,
        [tenant.clone(), other],
        "a tenant with a sale only is listed, and no chain shows up as a tenant"
    );
    assert_eq!(verify(&log, &tenant).await?, 4);

    let changed = log
        .apply_retention(
            &tenant,
            &RetentionPolicy::default(),
            "2028-03-08T08:00:01Z".parse()?,
        )
        .await?;
    assert_eq!((changed.redacted, changed.deleted), (2, 2));
    assert!(kept(&log, &tenant, AuditChain::Main).await?.is_empty());
    assert_eq!(
        kept(&log, &tenant, AuditChain::Consent).await?,
        [readable("consent_changed")]
    );
    assert_eq!(
        kept(&log, &tenant, AuditChain::Billing).await?,
        [readable("billing_changed")]
    );
    assert_eq!(verify(&log, &tenant).await?, 2);
    Ok(())
}

#[tokio::test]
async fn a_long_lived_entry_holds_no_login_back_in_memory() -> Result<(), TestError> {
    logins_go_while_a_consent_and_a_sale_stay(MemoryAuditLog::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_long_lived_entry_holds_no_login_back() -> Result<(), TestError> {
    let (_container, pool) = database().await?;
    logins_go_while_a_consent_and_a_sale_stay(PostgresAuditLog::new(pool)).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_reaches_both_chains_or_none() -> Result<(), TestError> {
    let (_container, pool) = database().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = TenantId::new("tenant-a")?;
    let now = Timestamp::now();
    let alice = person(1);
    log.append(&tenant, &consent(alice, ConsentChange::Granted)?, now)
        .await?;

    let mut transaction = pool.begin().await?;
    append_in_transaction(&mut transaction, &tenant, &erased(alice), now).await?;
    transaction.rollback().await?;

    sqlx::raw_sql(
        "CREATE FUNCTION refuse_main() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$; \
         CREATE TRIGGER refuse_main BEFORE INSERT ON baukit_audit_entries \
         FOR EACH ROW WHEN (NEW.tenant_id = 'tenant-a') EXECUTE FUNCTION refuse_main();",
    )
    .execute(&pool)
    .await?;
    assert!(log.append(&tenant, &erased(alice), now).await.is_err());
    sqlx::raw_sql("DROP TRIGGER refuse_main ON baukit_audit_entries")
        .execute(&pool)
        .await?;

    assert!(kept(&log, &tenant, AuditChain::Main).await?.is_empty());
    assert_eq!(
        kept(&log, &tenant, AuditChain::Consent).await?,
        [readable("consent_changed")]
    );
    assert_eq!(verify(&log, &tenant).await?, 1);

    let entry = log.append(&tenant, &erased(alice), now).await?;
    assert_eq!((entry.chain, entry.seq), (AuditChain::Main, 1));
    assert_eq!(
        kept(&log, &tenant, AuditChain::Consent).await?,
        [readable("consent_changed"), readable("subject_erased")]
    );
    assert_eq!(verify(&log, &tenant).await?, 3);
    Ok(())
}

/// Stores a consent the way version 1 did, as the first entry of the main chain.
async fn insert_version_1(
    pool: &PgPool,
    tenant: &TenantId,
    event: &AuditEvent,
    at: Timestamp,
) -> Result<(), TestError> {
    const VERSION: u32 = 1;

    let header = EntryHeader {
        tenant,
        chain: AuditChain::Main,
        seq: 1,
        occurred_at: at,
        data_class: DataClass::Privacy,
        event_type: event.event_type(),
        event_version: VERSION,
        subject: event.subject(),
        payload_digest: payload_digest(event)?,
    };
    let hash = chain_hash(&GENESIS, &header)?;
    sqlx::query(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         VALUES ($1, 1, $2, 1, $3)",
    )
    .bind(tenant.as_str())
    .bind(hash.as_slice())
    .bind(GENESIS.as_slice())
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO baukit_audit_entries (tenant_id, seq, occurred_at, data_class, event_type, \
         event_version, subject, payload, payload_digest, prev_hash, hash) \
         VALUES ($1, 1, $2, 'privacy', $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(tenant.as_str())
    .bind(at.to_sqlx())
    .bind(header.event_type)
    .bind(i64::from(VERSION))
    .bind(event.subject().map(|subject| subject.as_uuid()))
    .bind(serde_json::to_value(event)?)
    .bind(header.payload_digest.as_slice())
    .bind(GENESIS.as_slice())
    .bind(hash.as_slice())
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_of_version_1_ends_with_an_entry_of_the_consent_chain() -> Result<(), TestError> {
    let (_container, pool) = database().await?;
    let log = PostgresAuditLog::new(pool.clone());
    let tenant = TenantId::new("tenant-a")?;
    let alice = person(1);
    let granted = consent(alice, ConsentChange::Granted)?;
    insert_version_1(&pool, &tenant, &granted, "2021-06-01T00:00:00Z".parse()?).await?;
    log.append(&tenant, &login(alice), "2021-07-01T00:00:00Z".parse()?)
        .await?;
    assert_eq!(verify(&log, &tenant).await?, 2);

    let retain = async |now: &str| -> Result<(), TestError> {
        log.apply_retention(&tenant, &RetentionPolicy::default(), now.parse()?)
            .await?;
        Ok(())
    };
    retain("2026-05-31T00:00:00Z").await?;
    assert_eq!(
        kept(&log, &tenant, AuditChain::Main).await?,
        [readable("consent_changed"), ("login".to_owned(), false)]
    );
    log.append(
        &tenant,
        &consent(alice, ConsentChange::Withdrawn)?,
        "2026-06-01T00:00:00Z".parse()?,
    )
    .await?;
    retain("2029-06-01T00:00:00Z").await?;
    assert_eq!(
        kept(&log, &tenant, AuditChain::Main).await?,
        [readable("consent_changed"), ("login".to_owned(), false)]
    );
    assert_eq!(verify(&log, &tenant).await?, 3);
    retain("2029-06-02T00:00:00Z").await?;
    for chain in AuditChain::ALL {
        assert!(kept(&log, &tenant, chain).await?.is_empty());
    }
    assert_eq!(verify(&log, &tenant).await?, 0);
    Ok(())
}
