use std::{
    error::Error,
    future::Future as _,
    pin::pin,
    task::{Context, Poll, Waker},
};

use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    crypto::{self, REFRESH_TOKEN_FIELD, Tokens},
    ring_tests::{migrations, opened, postgres_store},
    store::{
        PostgresSessionStore, SessionAccess, SessionRow, SessionStore as _, SessionTransaction as _,
    },
};

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const SUBJECT: &str = "alice";
const SECRET_HASH_LENGTH: usize = 32;

async fn sealed_row(store: &PostgresSessionStore, refresh: &str) -> Result<SessionRow, TestError> {
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let tokens = Tokens {
        refresh_token: refresh,
        id_token: Some("id-token"),
        grace_access_token: None,
    };
    let keys = store.keys().active_keys().await?;
    Ok(SessionRow {
        id,
        secret_hash: vec![0; SECRET_HASH_LENGTH],
        family_id: Uuid::now_v7(),
        subject: SUBJECT.to_owned(),
        tokens: Some(crypto::seal(keys.cipher(), id, SUBJECT, tokens)?),
        created_at: now,
        last_used_at: now,
        idle_expires_at: now,
        absolute_expires_at: now,
        revoked_at: None,
        rotated_to: None,
        grace_expires_at: None,
        grace_until: None,
    })
}

async fn insert(store: &PostgresSessionStore, row: &SessionRow) -> TestResult {
    let mut transaction = store.begin(&SessionAccess::Presented(row.id)).await?;
    transaction.insert(row).await?;
    transaction.commit().await?;
    Ok(())
}

async fn opens(store: &PostgresSessionStore, id: Uuid) -> Result<bool, TestError> {
    let mut transaction = store.begin(&SessionAccess::Presented(id)).await?;
    let row = transaction.lock(id).await?.ok_or("row missing")?;
    let token = opened(store.keys(), &row, REFRESH_TOKEN_FIELD).await;
    Ok(token.is_ok())
}

const TAMPERING: [&str; 3] = [
    "UPDATE baukit_auth_browser_sessions SET id_token = NULL WHERE id = $1 AND $2 = $2",
    "UPDATE baukit_auth_browser_sessions t SET id_token = d.id_token
     FROM baukit_auth_browser_sessions d WHERE t.id = $1 AND d.id = $2",
    "UPDATE baukit_auth_browser_sessions t SET record_id = d.record_id
     FROM baukit_auth_browser_sessions d WHERE t.id = $1 AND d.id = $2",
];

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn sealed_rows_reject_tampering() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let donor = sealed_row(&store, "donor").await?;
    insert(&store, &donor).await?;
    for sql in TAMPERING {
        let target = sealed_row(&store, "target").await?;
        insert(&store, &target).await?;
        assert!(opens(&store, target.id).await?, "{sql}");
        sqlx::query(sql)
            .bind(target.id)
            .bind(donor.id)
            .execute(&pool)
            .await?;
        assert!(!opens(&store, target.id).await?, "{sql}");
    }
    let half_sealed = "UPDATE baukit_auth_browser_sessions SET record_id = NULL WHERE id = $1";
    let refused = sqlx::query(half_sealed).bind(donor.id).execute(&pool).await;
    assert!(refused.is_err(), "a row names its whole record or none");
    assert!(opens(&store, donor.id).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_abandoned_insert_leaves_later_writes_in_the_transaction() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let later = sealed_row(&store, "later").await?;
    let mut transaction = store.begin(&SessionAccess::Presented(later.id)).await?;
    let mut context = Context::from_waker(Waker::noop());
    loop {
        let abandoned = sealed_row(&store, "abandoned").await?;
        match pin!(transaction.insert(&abandoned)).poll(&mut context) {
            Poll::Ready(inserted) => inserted?,
            Poll::Pending => break,
        }
    }
    transaction.insert(&later).await?;
    drop(transaction);
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(stored, 0);
    Ok(())
}
