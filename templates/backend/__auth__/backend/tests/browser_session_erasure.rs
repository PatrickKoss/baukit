use std::{error::Error, path::PathBuf};

use baukit_erasure::ProductErasure as _;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use {{ context.app_crate }}_postgres::PostgresProfileErasure;

const ERASED: &str = "erased-subject";
const KEPT: &str = "kept-subject";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn profile_erasure_deletes_only_the_erased_subjects_browser_sessions()
-> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let container = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = container
        .owner_connection_url()
        .ok_or("missing owner URL")?;
    let pool = PgPool::connect(owner_url).await?;
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    insert_data_key(&pool).await?;
    insert_session(&pool, ERASED, expires_at).await?;
    insert_session(&pool, ERASED, expires_at).await?;
    insert_session(&pool, KEPT, expires_at).await?;

    let mut work = baukit_erasure::PgUnitOfWork::new(pool.begin().await?);
    PostgresProfileErasure::default()
        .erase(&mut work, ERASED)
        .await?;
    work.into_transaction().commit().await?;

    let subjects: Vec<String> =
        sqlx::query_scalar("SELECT subject FROM baukit_auth_browser_sessions")
            .fetch_all(&pool)
            .await?;
    assert_eq!(subjects, [KEPT]);
    Ok(())
}

async fn insert_data_key(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ('browser_sessions', now());
         INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at)
         VALUES ('browser_sessions', 1, 'active', decode(repeat('00', 60), 'hex'), now());",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_session(
    pool: &PgPool,
    subject: &str,
    expires_at: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO baukit_auth_browser_sessions (
             id, secret_hash, family_id, subject, ring, key_version, record_id, refresh_token,
             created_at, last_used_at, idle_expires_at, absolute_expires_at
         ) VALUES ($1, $2, $3, $4, 'browser_sessions', 1, $1, $5, now(), now(), $6, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(vec![0_u8; 32])
    .bind(Uuid::new_v4())
    .bind(subject)
    .bind(vec![0_u8; 16])
    .bind(jiff_sqlx::Timestamp::from(expires_at))
    .execute(pool)
    .await?;
    Ok(())
}
