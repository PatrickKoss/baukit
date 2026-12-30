use super::{
    lock_owner,
    rows::{CodeRow, LinkRow},
    storage,
};
use crate::domain::{LinkCode, SuiteLink};
use crate::ports::SuiteStoreError;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use uuid::Uuid;

pub(super) async fn create_in_transaction(
    tx: &mut sqlx::PgConnection,
    c: &LinkCode,
) -> Result<(), SuiteStoreError> {
    sqlx::query(
        r#"INSERT INTO suite_link_codes(code_hash,
            user_id,
            peer_app,
            code_challenge,
            suite_subject,
            auto_approved,
            expires_at,
            created_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8)"#,
    )
    .bind(c.code_hash.as_slice())
    .bind(c.user_id)
    .bind(&c.peer_app)
    .bind(&c.code_challenge)
    .bind(c.suite_subject.as_deref())
    .bind(c.auto_approved)
    .bind(c.expires_at.to_sqlx())
    .bind(c.created_at.to_sqlx())
    .execute(&mut *tx)
    .await
    .map_err(storage)?;
    Ok(())
}

pub(super) async fn for_update(
    tx: &mut sqlx::PgConnection,
    hash: [u8; 32],
) -> Result<Option<LinkCode>, SuiteStoreError> {
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM suite_link_codes WHERE code_hash=$1")
            .bind(hash.as_slice())
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
    if let Some(owner) = owner {
        lock_owner(tx, owner).await?;
    }
    sqlx::query_as::<_, CodeRow>(r#"SELECT code_hash, user_id, peer_app, code_challenge, suite_subject, auto_approved, link_id, expires_at, consumed_at, created_at FROM suite_link_codes WHERE code_hash=$1 FOR UPDATE"#)
.bind(hash.as_slice())
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?
    .map(TryInto::try_into)
    .transpose()
}

pub(super) async fn link_for_code_in_transaction(
    tx: &mut sqlx::PgConnection,
    hash: [u8; 32],
) -> Result<Option<SuiteLink>, SuiteStoreError> {
    sqlx::query_as::<_, LinkRow>(r#"SELECT l.id, l.user_id, l.peer_app, l.role, l.remote_link_id, l.remote_subject, l.remote_display_name, l.suite_subject, l.status, l.secret_ciphertext, l.secret_nonce, l.secret_ring, l.secret_key_version, l.secret_record_id, l.sends, l.receives, l.share_xp, l.reward_mode, l.delivery_health, l.consecutive_failures, l.next_probe_at, l.failed_probes, l.last_delivery_at, l.last_failure_at, l.last_failure_code, l.last_received_at, l.created_at, l.updated_at, l.revoked_at FROM suite_links l JOIN suite_link_codes c ON c.link_id=l.id WHERE c.code_hash=$1"#)
.bind(hash.as_slice())
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?.map(TryInto::try_into).transpose()
}

pub(super) async fn consume_in_transaction(
    tx: &mut sqlx::PgConnection,
    hash: [u8; 32],
    link: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let n = sqlx::query(
        r#"UPDATE suite_link_codes
            SET consumed_at=$3,link_id=$2
            WHERE code_hash=$1
            AND consumed_at IS NULL
            AND expires_at>$3
            AND link_id IS NULL"#,
    )
    .bind(hash.as_slice())
    .bind(link)
    .bind(now.to_sqlx())
    .execute(&mut *tx)
    .await
    .map_err(storage)?
    .rows_affected();
    if n != 1 {
        return Err(SuiteStoreError::CodeInvalid);
    }
    Ok(())
}
