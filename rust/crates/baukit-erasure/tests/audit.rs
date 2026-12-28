use crate::{postgres_database, profiles_product};

use baukit_audit::{
    AuditChain, AuditLog, ChainVerification, PostgresAuditEvents, PostgresAuditLog, RecordedAction,
    RecordingAuditEvents, TenantId, TenantVerification,
};
use baukit_erasure::{ErasureService, ErasureState, IdentityRetention, NoAccountDeleter};
use postgres_database::database;
use profiles_product::Product;
use std::{error::Error, sync::Arc};

use baukit_audit::{AuditAction, AuditEvents as _, LoginMethod, Outcome};
use baukit_auth::{ApiTokenAuditAccount, ApiTokenService, ApiTokenStoreError, NewApiToken};
use baukit_test::InMemoryApiTokenStore;
use jiff::Timestamp;
use uuid::Uuid;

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
    let entries = log.entries(&tenant, AuditChain::Main, 0, PAGE).await?;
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

/// A product whose token owners are internal user ids, mapped to one authentication subject.
#[derive(Clone)]
struct InternalUsers {
    owner_id: Uuid,
    subject: String,
}

impl ApiTokenAuditAccount for InternalUsers {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        if owner_id == self.owner_id {
            Ok(self.subject.clone())
        } else {
            Err(ApiTokenStoreError::internal("unknown owner"))
        }
    }
}

async fn subject_rows(pool: &sqlx::PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM baukit_audit_subjects")
        .fetch_one(pool)
        .await
}

/// Tokens, a login and the erasure of one account, all through the PostgreSQL adapter.
async fn erase_account_after_tokens_and_login(
    owner_id: Uuid,
    account: Option<InternalUsers>,
) -> Result<(), Box<dyn Error>> {
    let (_container, pool, store) = database().await?;
    sqlx::raw_sql(baukit_audit::POSTGRES_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    let tenant = TenantId::new(TENANT)?;
    let audit = PostgresAuditEvents::new(pool.clone(), tenant.clone());
    let subject = account
        .as_ref()
        .map_or_else(|| owner_id.to_string(), |users| users.subject.clone());
    sqlx::query("INSERT INTO profiles VALUES ($1)")
        .bind(&subject)
        .execute(&pool)
        .await?;
    let tokens = ApiTokenService::new(Arc::new(InMemoryApiTokenStore::new()))
        .with_audit_events(audit.clone());
    let expires_at = Timestamp::now() + jiff::SignedDuration::from_hours(1);
    let request = NewApiToken::new("CI", ["builds:read"], expires_at);
    match account {
        Some(users) => {
            let tokens = tokens.with_audit_account(users);
            let issued = tokens.issue(owner_id, request).await?;
            tokens.revoke(owner_id, issued.token.id).await?;
        }
        None => {
            let issued = tokens.issue(owner_id, request).await?;
            tokens.revoke(owner_id, issued.token.id).await?;
        }
    }
    let login = AuditAction::Login {
        account: &subject,
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    };
    audit.record(login, Timestamp::now()).await?;
    assert_eq!(subject_rows(&pool).await?, 1, "one pseudonym per account");

    ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?
        .with_audit_events(audit)
        .erase(&subject, None, "audit-account-key-01", &Product)
        .await?;

    assert_eq!(subject_rows(&pool).await?, 0, "erasure unlinks every entry");
    assert!(matches!(
        ChainVerification::new(PostgresAuditLog::new(pool))
            .verify_tenant(&tenant)
            .await?,
        TenantVerification::Intact(4)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_unlinks_token_and_login_entries_of_the_account() -> Result<(), Box<dyn Error>> {
    erase_account_after_tokens_and_login(Uuid::new_v4(), None).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_unlinks_token_entries_of_internal_owner_ids() -> Result<(), Box<dyn Error>> {
    let users = InternalUsers {
        owner_id: Uuid::new_v4(),
        subject: "oidc|alice-subject".to_owned(),
    };
    erase_account_after_tokens_and_login(users.owner_id, Some(users)).await
}
