use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn insert_data_key(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ('browser_sessions', now());
         INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at)
         VALUES ('browser_sessions', 1, 'active', decode(repeat('00', 60), 'hex'), now());",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn insert_session(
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
