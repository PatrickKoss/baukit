#[path = "support/postgres_database.rs"]
mod postgres_database;
#[path = "support/profiles_product.rs"]
mod profiles_product;

use baukit_audit::{
    AuditLog, ChainVerification, PostgresAuditEvents, PostgresAuditLog, RecordedAction,
    RecordingAuditEvents, TenantId, TenantVerification,
};
use baukit_erasure::{ErasureService, ErasureState, IdentityRetention, NoAccountDeleter};
use postgres_database::database;
use profiles_product::Product;
use std::error::Error;

const TENANT: &str = "erasure-tenant";
const PAGE: u32 = 100;

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_records_one_subject_erased_action() -> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = database().await?;
    let audit = RecordingAuditEvents::new();
    let service = ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?
        .with_audit_events(audit.clone());

    let receipt = service
        .erase("alice", None, "audit-record-key-01", &Product)
        .await?;
    service
        .erase("alice", None, "audit-record-key-01", &Product)
        .await?;

    assert_eq!(receipt.status, ErasureState::Completed);
    assert_eq!(
        audit.actions(),
        [RecordedAction {
            event_type: "subject_erased",
            accounts: vec!["alice".to_owned()],
        }],
        "a replayed request records nothing"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_appends_to_the_chain_and_forgets_the_pseudonym() -> Result<(), Box<dyn Error>> {
    let (_container, pool, store) = database().await?;
    sqlx::raw_sql(baukit_audit::POSTGRES_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    let tenant = TenantId::new(TENANT)?;
    let service = ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?
        .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant.clone()));

    service
        .erase("alice", None, "audit-chain-key-01", &Product)
        .await?;

    let log = PostgresAuditLog::new(pool.clone());
    let entries = log.entries(&tenant, 0, PAGE).await?;
    let [entry] = entries.as_slice() else {
        return Err(format!("expected one entry, found {}", entries.len()).into());
    };
    assert_eq!(entry.event_type, "subject_erased");
    assert!(matches!(
        ChainVerification::new(log).verify_tenant(&tenant).await?,
        TenantVerification::Intact(1)
    ));
    let stored = serde_json::to_string(&entry.payload)?;
    assert!(!stored.contains("alice"), "payload holds pseudonyms only");
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_subjects WHERE external_id = 'alice'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked, 0, "erasure unlinks the pseudonym");
    Ok(())
}
