#![cfg(test)]
use crate::postgres_database;

use std::{error::Error, time::Duration};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureAudit, ErasureError, ErasureOutcome, ErasurePreflight, ErasureService, ErasureStore,
    IdentityRetention, NoAccountDeleter, POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL,
    POSTGRES_SUBJECT_KEYS_MIGRATION_SQL, ProductErasure, test_support::started_memory_store,
};
use baukit_jobs::MemoryJobStore;

const SHARED_KEY: &str = "shared-erase-key-01";
const UNUSED_KEY: &str = "unused-erase-key-01";
const LOCK_ACQUIRE: Duration = Duration::from_secs(10);

struct NoRows;

impl<U: Send> ProductErasure<U> for NoRows {
    async fn erase(&self, _work: &mut U, _subject: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

fn without_its_own_values(outcome: &ErasureOutcome) -> Result<String, serde_json::Error> {
    let mut body = serde_json::to_value(outcome)?;
    for field in ["operationId", "completedAt"] {
        body[field] = body[field].is_string().into();
    }
    serde_json::to_string(&body)
}

async fn check_a_key_of_another_account<S>(store: S) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
{
    let service = ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?;
    let alice = service.erase("alice", None, SHARED_KEY, &NoRows).await?;

    for (subject, key) in [("bob", SHARED_KEY), ("carol", UNUSED_KEY)] {
        assert_eq!(
            service.preflight(subject, None, key).await?,
            ErasurePreflight::Proceed,
            "{subject}"
        );
        assert!(
            service
                .store()
                .status(subject, alice.operation_id)
                .await?
                .is_none()
        );
    }
    let bob = service.erase("bob", None, SHARED_KEY, &NoRows).await?;
    let carol = service.erase("carol", None, UNUSED_KEY, &NoRows).await?;
    assert_eq!(
        without_its_own_values(&bob)?,
        without_its_own_values(&carol)?
    );
    assert_ne!(bob.operation_id, alice.operation_id);

    for (subject, outcome) in [("alice", &alice), ("bob", &bob)] {
        assert_eq!(
            &service.erase(subject, None, SHARED_KEY, &NoRows).await?,
            outcome,
            "{subject}"
        );
        assert_eq!(
            service.preflight(subject, None, SHARED_KEY).await?,
            ErasurePreflight::Replay(outcome.clone()),
            "{subject}"
        );
    }
    assert!(matches!(
        service.erase("bob", None, UNUSED_KEY, &NoRows).await,
        Err(ErasureError::ProfileErased)
    ));
    Ok(())
}

async fn check_an_erasure_does_not_wait_for_another_account<S>(
    store: S,
) -> Result<(), Box<dyn Error>>
where
    S: ErasureStore,
    NoAuditEvents: ErasureAudit<S::UnitOfWork>,
{
    let service = ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?;
    let mut alice = service.store().begin().await?;
    service
        .store()
        .lock_key(&mut alice, "alice", SHARED_KEY)
        .await?;
    let bob = service.erase("bob", None, SHARED_KEY, &NoRows);
    tokio::time::timeout(LOCK_ACQUIRE, bob).await??;
    Ok(())
}

#[tokio::test]
async fn a_key_of_another_account_answers_like_an_unused_one_in_memory()
-> Result<(), Box<dyn Error>> {
    check_a_key_of_another_account(started_memory_store(MemoryJobStore::new()).await?).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_key_of_another_account_answers_like_an_unused_one_in_postgres()
-> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_a_key_of_another_account(store).await
}

#[tokio::test]
async fn an_erasure_does_not_wait_for_another_account_with_its_key_in_memory()
-> Result<(), Box<dyn Error>> {
    let store = started_memory_store(MemoryJobStore::new()).await?;
    check_an_erasure_does_not_wait_for_another_account(store).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_does_not_wait_for_another_account_with_its_key_in_postgres()
-> Result<(), Box<dyn Error>> {
    let (_container, _pool, store) = postgres_database::database().await?;
    check_an_erasure_does_not_wait_for_another_account(store).await
}

async fn has_global_key(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM pg_constraint WHERE conname = 'erasure_operations_key_hash_key'
         AND conrelid = 'erasure_operations'::regclass)",
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_global_key_stays_until_the_index_of_the_subject_is_valid() -> Result<(), Box<dyn Error>>
{
    let (_container, pool, _store) = postgres_database::database().await?;
    sqlx::raw_sql(
        "ALTER TABLE erasure_operations
             ADD CONSTRAINT erasure_operations_key_hash_key UNIQUE (key_hash);
         UPDATE pg_index SET indisvalid = false
             WHERE indexrelid = 'erasure_operations_subject_key_idx'::regclass;",
    )
    .execute(&pool)
    .await?;

    sqlx::raw_sql(POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    let refused = sqlx::raw_sql(POSTGRES_SUBJECT_KEYS_MIGRATION_SQL)
        .execute(&pool)
        .await;
    assert!(refused.is_err());
    assert!(has_global_key(&pool).await?);

    sqlx::raw_sql("DROP INDEX CONCURRENTLY erasure_operations_subject_key_idx")
        .execute(&pool)
        .await?;
    assert!(
        sqlx::raw_sql(POSTGRES_SUBJECT_KEYS_MIGRATION_SQL)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(has_global_key(&pool).await?);

    sqlx::raw_sql(POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    for _ in 0..2 {
        sqlx::raw_sql(POSTGRES_SUBJECT_KEYS_MIGRATION_SQL)
            .execute(&pool)
            .await?;
        assert!(!has_global_key(&pool).await?);
    }
    Ok(())
}
