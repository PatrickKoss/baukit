use super::{
    PostgresSuiteLinkStore, changed, lock_owner,
    rows::{self, LinkRow},
    storage,
};
use crate::domain::{RewardMode, SuiteLink};
use crate::ports::{SuiteLinkStore, SuiteStoreError};
use baukit_core::savepoint::Savepoint;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use sqlx::PgPool;
use uuid::Uuid;

pub(super) async fn for_update(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    id: Uuid,
) -> Result<SuiteLink, SuiteStoreError> {
    lock_owner(tx, owner).await?;
    lock_link_row(tx, owner, id).await
}

pub(super) async fn active_for_update(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    peer: &str,
) -> Result<Option<SuiteLink>, SuiteStoreError> {
    lock_owner(tx, owner).await?;
    sqlx::query_as::<_, LinkRow>(r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links WHERE user_id=$1 AND peer_app=$2 AND status<>'revoked' ORDER BY id FOR UPDATE"#)
.bind(owner)
.bind(peer)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?.map(TryInto::try_into).transpose()
}

pub(super) async fn insert_in_transaction(
    tx: &mut sqlx::PgConnection,
    l: &SuiteLink,
) -> Result<(), SuiteStoreError> {
    lock_owner(tx, l.user_id).await?;
    let mut savepoint = Savepoint::open(tx).await.map_err(storage)?;
    let inserted = sqlx::query(
        r#"INSERT INTO suite_links(id,
            user_id,
            peer_app,
            role,
            remote_link_id,
            remote_subject,
            remote_display_name,
            suite_subject,
            status,
            secret_ciphertext,
            secret_nonce,
            secret_ring,
            secret_key_version,
            secret_record_id,
            sends,
            receives,
            share_xp,
            reward_mode,
            delivery_health,
            created_at,
            updated_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21)"#,
    )
    .bind(l.id)
    .bind(l.user_id)
    .bind(&l.peer_app)
    .bind(l.role.as_str())
    .bind(l.remote_link_id)
    .bind(&l.remote_subject)
    .bind(l.remote_display_name.as_deref())
    .bind(l.suite_subject.as_deref())
    .bind(l.status.as_str())
    .bind(&l.secret.ciphertext)
    .bind(&l.secret.nonce)
    .bind(&l.secret.ring)
    .bind(l.secret.key_version)
    .bind(l.secret.record_id)
    .bind(&l.sends)
    .bind(&l.receives)
    .bind(l.share_xp)
    .bind(l.reward_mode.as_str())
    .bind(l.delivery_health.as_str())
    .bind(l.created_at.to_sqlx())
    .bind(l.updated_at.to_sqlx())
    .execute(savepoint.connection())
    .await
    .map(drop)
    .map_err(storage);
    savepoint.close(inserted, storage).await
}

pub(super) async fn revoke_in_transaction(
    store: &PostgresSuiteLinkStore,
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    id: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    store.link_for_update(tx, owner, id).await?;
    changed(sqlx::query(r#"UPDATE suite_links SET status='revoked',revoked_at=COALESCE(revoked_at,$2),updated_at=$2 WHERE id=$1 AND user_id=$3"#)
.bind(id)
.bind(now.to_sqlx())
.bind(owner)
    .execute(&mut *tx)
    .await
    .map_err(storage)?.rows_affected())
}

pub(super) async fn find(
    store: &PostgresSuiteLinkStore,
    id: Uuid,
) -> Result<Option<SuiteLink>, SuiteStoreError> {
    sqlx::query_as::<_, LinkRow>(
        r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links WHERE id=$1"#,
    )
    .bind(id)
    .fetch_optional(&store.pool)
    .await
    .map_err(storage)?
    .map(TryInto::try_into)
    .transpose()
}

pub(super) async fn find_for_owner(
    store: &PostgresSuiteLinkStore,
    id: Uuid,
    owner: Uuid,
) -> Result<Option<SuiteLink>, SuiteStoreError> {
    let owned: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM suite_links WHERE id=$1 AND user_id=$2)")
            .bind(id)
            .bind(owner)
            .fetch_one(&store.pool)
            .await
            .map_err(storage)?;
    if !owned {
        return Ok(None);
    }
    sqlx::query_as::<_, LinkRow>(
        r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links WHERE id=$1 AND user_id=$2"#,
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&store.pool)
    .await
    .map_err(storage)?
    .map(TryInto::try_into)
    .transpose()
}

pub(super) async fn list(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
) -> Result<Vec<SuiteLink>, SuiteStoreError> {
    sqlx::query_as::<_, LinkRow>(r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links WHERE user_id=$1 AND status<>'revoked' ORDER BY created_at,id"#)
.bind(owner)
    .fetch_all(&store.pool)
    .await
    .map_err(storage)?.into_iter()
    .map(TryInto::try_into)
    .collect()
}

pub(super) async fn update_preferences(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    xp: Option<bool>,
    mode: Option<RewardMode>,
    now: Timestamp,
) -> Result<SuiteLink, SuiteStoreError> {
    let mut tx = store.begin_transaction().await?;
    store.link_for_update(&mut tx, owner, id).await?;
    let row = sqlx::query_as::<_, LinkRow>(
        r#"UPDATE suite_links
            SET share_xp=COALESCE($3,share_xp),reward_mode=COALESCE($4,reward_mode),updated_at=$5
            WHERE id=$1
            AND user_id=$2
            AND status<>'revoked'
            RETURNING id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at"#,
    )
    .bind(id)
    .bind(owner)
    .bind(xp)
    .bind(mode.map(RewardMode::as_str))
    .bind(now.to_sqlx())
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?
    .ok_or(SuiteStoreError::NotFound)?
    .try_into()?;
    store.commit_transaction(tx).await?;
    Ok(row)
}

pub(super) async fn reenable(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    now: Timestamp,
) -> Result<SuiteLink, SuiteStoreError> {
    let mut tx = store.begin_transaction().await?;
    store.link_for_update(&mut tx, owner, id).await?;
    let row = sqlx::query_as::<_, LinkRow>(r#"UPDATE suite_links
            SET delivery_health='healthy',consecutive_failures=0,next_probe_at=NULL,failed_probes=0,last_failure_code=NULL,updated_at=$3
            WHERE id=$1
            AND user_id=$2
            AND status='active'
            RETURNING id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at"#)
.bind(id)
.bind(owner)
.bind(now.to_sqlx())
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?.ok_or(SuiteStoreError::NotFound)?.try_into()?;
    store.commit_transaction(tx).await?;
    Ok(row)
}

pub(crate) async fn links_for_erasure(
    pool: &PgPool,
    owner: Uuid,
) -> Result<Vec<SuiteLink>, sqlx::Error> {
    let rows = sqlx::query_as::<_, LinkRow>(
        r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links
            WHERE user_id=$1 AND (status IN ('active','needs_attention') OR (status='revoked'
            AND EXISTS(SELECT 1 FROM job_outbox WHERE job_type='suite.links.revoke'
            AND status IN ('pending','running') AND payload->>'link_id'=suite_links.id::text)))
            ORDER BY id"#,
    )
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows::readable_links(rows))
}

async fn lock_link_row(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    id: Uuid,
) -> Result<SuiteLink, SuiteStoreError> {
    sqlx::query_as::<_, LinkRow>("SELECT * FROM suite_links WHERE id=$1 AND user_id=$2 FOR UPDATE")
        .bind(id)
        .bind(owner)
        .fetch_optional(tx)
        .await
        .map_err(storage)?
        .ok_or(SuiteStoreError::NotFound)?
        .try_into()
}
