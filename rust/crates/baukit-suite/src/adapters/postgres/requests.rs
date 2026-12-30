use super::{PostgresSuiteLinkStore, lock_owner, rows::RequestRow, storage};
use crate::domain::{LinkRequest, PreparedExchange, SUITE_REPLAY_INTERVAL_SECONDS};
use crate::ports::SuiteStoreError;
use baukit_core::savepoint::Savepoint;
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use uuid::Uuid;

pub(super) fn replay_retry_after_seconds(last: Option<Timestamp>, now: Timestamp) -> u64 {
    last.map(|last| {
        let millis = (last + SignedDuration::from_secs(SUITE_REPLAY_INTERVAL_SECONDS) - now)
            .as_millis()
            .saturating_add(999)
            .max(0);
        u64::try_from(millis / 1000).unwrap_or(u64::MAX)
    })
    .unwrap_or(0)
}

pub(super) async fn create_in_transaction(
    tx: &mut sqlx::PgConnection,
    r: &LinkRequest,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    lock_owner(tx, r.user_id).await?;
    sqlx::query(
        r#"UPDATE suite_link_requests SET consumed_at=$3, initiator_link_id=NULL,
            secret_ciphertext=NULL, secret_nonce=NULL, secret_ring=NULL, secret_key_version=NULL, secret_record_id=NULL WHERE user_id=$1
            AND peer_app=$2
            AND consumed_at IS NULL"#,
    )
    .bind(r.user_id)
    .bind(&r.peer_app)
    .bind(now.to_sqlx())
    .execute(&mut *tx)
    .await
    .map_err(storage)?;
    let mut savepoint = Savepoint::open(tx).await.map_err(storage)?;
    let inserted = sqlx::query(
        r#"INSERT INTO suite_link_requests(id,
            user_id,
            peer_app,
            state_hash,
            verifier_ciphertext,
            verifier_nonce,
            verifier_ring,
            verifier_key_version,
            verifier_record_id,
            client_state_nonce,
            return_url,
            expires_at,
            created_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)"#,
    )
    .bind(r.id)
    .bind(r.user_id)
    .bind(&r.peer_app)
    .bind(r.state_hash.as_slice())
    .bind(&r.verifier.ciphertext)
    .bind(&r.verifier.nonce)
    .bind(&r.verifier.ring)
    .bind(r.verifier.key_version)
    .bind(r.verifier.record_id)
    .bind(&r.client_state_nonce)
    .bind(&r.return_url)
    .bind(r.expires_at.to_sqlx())
    .bind(r.created_at.to_sqlx())
    .execute(savepoint.connection())
    .await
    .map(drop)
    .map_err(storage);
    savepoint.close(inserted, storage).await
}

pub(super) async fn find_by_state_hash(
    store: &PostgresSuiteLinkStore,
    hash: [u8; 32],
) -> Result<Option<LinkRequest>, SuiteStoreError> {
    sqlx::query_as::<_, RequestRow>(r#"SELECT id, user_id, peer_app, state_hash, verifier_ciphertext, verifier_nonce,
            verifier_ring, verifier_key_version, verifier_record_id, client_state_nonce, return_url, link_id, initiator_link_id,
            secret_ciphertext, secret_nonce, secret_ring, secret_key_version, secret_record_id, expires_at, consumed_at, created_at FROM suite_link_requests WHERE state_hash=$1"#)
.bind(hash.as_slice())
        .fetch_optional(&store.pool)
        .await
        .map_err(storage)?
        .map(TryInto::try_into)
        .transpose()
}

pub(super) async fn for_owner_for_update(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    owner: Uuid,
) -> Result<Option<LinkRequest>, SuiteStoreError> {
    lock_owner(tx, owner).await?;
    sqlx::query_as::<_, RequestRow>(r#"SELECT id, user_id, peer_app, state_hash, verifier_ciphertext, verifier_nonce,
            verifier_ring, verifier_key_version, verifier_record_id, client_state_nonce, return_url, link_id, initiator_link_id,
            secret_ciphertext, secret_nonce, secret_ring, secret_key_version, secret_record_id, expires_at, consumed_at, created_at FROM suite_link_requests WHERE id=$1 AND user_id=$2 FOR UPDATE"#)
.bind(id)
.bind(owner)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?
    .map(TryInto::try_into)
    .transpose()
}

pub(super) async fn prepare_exchange_in_transaction(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    owner: Uuid,
    exchange: &PreparedExchange,
) -> Result<(), SuiteStoreError> {
    let mut savepoint = Savepoint::open(tx).await.map_err(storage)?;
    let prepared = sqlx::query(r#"UPDATE suite_link_requests SET initiator_link_id=$3, secret_ciphertext=$4, secret_nonce=$5, secret_ring=$8, secret_key_version=$6, secret_record_id=$7 WHERE id=$1 AND user_id=$2 AND consumed_at IS NULL AND initiator_link_id IS NULL"#)
.bind(id)
.bind(owner)
.bind(exchange.link_id)
.bind(&exchange.secret.ciphertext)
.bind(&exchange.secret.nonce)
.bind(exchange.secret.key_version)
.bind(exchange.secret.record_id)
.bind(&exchange.secret.ring)
        .execute(savepoint.connection())
        .await
        .map_err(storage)
        .and_then(|updated| match updated.rows_affected() {
            1 => Ok(()),
            _ => Err(SuiteStoreError::CodeInvalid),
        });
    savepoint.close(prepared, storage).await
}

pub(super) async fn replay_retry_after(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    now: Timestamp,
) -> Result<u64, SuiteStoreError> {
    let last: Option<SqlTimestamp> =
        sqlx::query_scalar(r#"SELECT last_replay_at FROM suite_links WHERE id=$1 AND user_id=$2"#)
            .bind(id)
            .bind(owner)
            .fetch_optional(&store.pool)
            .await
            .map_err(storage)?
            .ok_or(SuiteStoreError::NotFound)?;
    Ok(replay_retry_after_seconds(
        last.map(SqlTimestamp::to_jiff),
        now,
    ))
}

pub(super) async fn consume_in_transaction(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    owner: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let n = sqlx::query(
        r#"UPDATE suite_link_requests
            SET consumed_at=$3, initiator_link_id=NULL, secret_ciphertext=NULL,
                secret_nonce=NULL, secret_ring=NULL, secret_key_version=NULL, secret_record_id=NULL
            WHERE id=$1
            AND user_id=$2
            AND consumed_at IS NULL
            AND expires_at>$3
            AND link_id IS NULL"#,
    )
    .bind(id)
    .bind(owner)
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

pub(super) async fn record_link_in_transaction(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    owner: Uuid,
    link: Uuid,
) -> Result<(), SuiteStoreError> {
    let n = sqlx::query(
        r#"UPDATE suite_link_requests
            SET link_id=$3
            WHERE id=$1
            AND user_id=$2
            AND consumed_at IS NOT NULL
            AND link_id IS NULL"#,
    )
    .bind(id)
    .bind(owner)
    .bind(link)
    .execute(&mut *tx)
    .await
    .map_err(storage)?
    .rows_affected();
    if n != 1 {
        return Err(SuiteStoreError::CodeInvalid);
    }
    Ok(())
}
