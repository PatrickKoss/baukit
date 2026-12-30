use super::{
    PostgresSuiteLinkStore, changed, invalid, lease,
    rows::{DeliveryRow, InboxRow},
    storage,
};
use crate::domain::{DeliveryAction, DeliveryState, LinkStatus, after_delivery, same_microsecond};
use crate::ports::{
    AppliedOutcome, AppliedOutcomeStatus, DeliveryLease, InboxIdentity, InboxLookup,
    SuiteDeliveryRecord, SuiteInboundEvent, SuiteLinkStore, SuiteStoreError,
};
use jiff::Timestamp;
use jiff_sqlx::ToSqlx;
use uuid::Uuid;

pub(super) async fn health(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    action: DeliveryAction,
    now: Timestamp,
) -> Result<DeliveryState, SuiteStoreError> {
    let mut tx = store.begin_system_transaction().await?;
    let link = store.link_for_update(&mut tx, owner, id).await?;
    let before = DeliveryState::from(&link);
    let after = if before.status == LinkStatus::Revoked {
        before
    } else {
        after_delivery(before, action, now)
    };
    sqlx::query(
        r#"UPDATE suite_links
            SET status=$2,
            delivery_health=$3,
            consecutive_failures=$4,
            last_delivery_at=CASE
            WHEN $5
            THEN $6
            ELSE last_delivery_at END,
            last_failure_at=CASE
            WHEN $7::text IS NOT NULL
            THEN GREATEST(last_failure_at, $6)
            ELSE last_failure_at END,
            last_failure_code=COALESCE($7,
            last_failure_code),
            revoked_at=CASE
            WHEN $2='revoked'
            THEN COALESCE(revoked_at,
            $6)
            ELSE revoked_at END,
            updated_at=$6, next_probe_at=$9, failed_probes=$10
            WHERE id=$1 AND user_id=$8"#,
    )
    .bind(id)
    .bind(after.status.as_str())
    .bind(after.health.as_str())
    .bind(i32::try_from(after.consecutive_failures).map_err(invalid)?)
    .bind(action == DeliveryAction::Delivered)
    .bind(now.to_sqlx())
    .bind(action.failure_code())
    .bind(owner)
    .bind(after.next_probe_at.map(|at| at.to_sqlx()))
    .bind(i32::try_from(after.failed_probes).map_err(invalid)?)
    .execute(&mut *tx)
    .await
    .map_err(storage)?;
    store.commit_transaction(tx).await?;
    Ok(after)
}

pub(super) async fn complete_delivery(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    lease: &DeliveryLease,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let mut tx = store.begin_system_transaction().await?;
    let link = store.link_for_update(&mut tx, owner, id).await?;
    let state = after_delivery(DeliveryState::from(&link), DeliveryAction::Delivered, now);
    changed(
        sqlx::query(
            r#"UPDATE suite_links SET delivery_health=$2,
            consecutive_failures=$3, next_probe_at=NULL, failed_probes=0,
            last_delivery_at=$4,
            updated_at=$4 WHERE id=$1 AND user_id=$5"#,
        )
        .bind(id)
        .bind(state.health.as_str())
        .bind(i32::try_from(state.consecutive_failures).map_err(invalid)?)
        .bind(now.to_sqlx())
        .bind(owner)
        .execute(&mut *tx)
        .await
        .map_err(storage)?
        .rows_affected(),
    )?;
    lease::complete(store, &mut tx, lease, now).await?;
    store.commit_transaction(tx).await
}

pub(super) async fn inbox_in_transaction(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    event: InboxIdentity<'_>,
) -> Result<InboxLookup, SuiteStoreError> {
    let row = sqlx::query_as::<_, InboxRow>(
        r#"SELECT payload_hash,
            event_type,
            occurred_at,
            outcome,
            ledger_entry_id FROM suite_inbound_events WHERE link_id=$1
            AND event_id=$2"#,
    )
    .bind(id)
    .bind(event.event_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    let Some(row) = row else {
        return Ok(InboxLookup::New);
    };
    if row.payload_hash != event.payload_hash
        || row.event_type != event.event_type
        || !same_microsecond(row.occurred_at.to_jiff(), event.occurred_at)
    {
        return Err(SuiteStoreError::EventIdConflict);
    }
    Ok(InboxLookup::Duplicate(AppliedOutcome {
        outcome: match row.outcome.as_str() {
            "granted" => AppliedOutcomeStatus::Granted,
            "no_rule" => AppliedOutcomeStatus::NoRule,
            "capped" => AppliedOutcomeStatus::Capped,
            _ => return Err(invalid("invalid inbox outcome")),
        },
        ledger_entry_id: row.ledger_entry_id,
    }))
}

pub(super) async fn record_inbound_in_transaction(
    store: &PostgresSuiteLinkStore,
    tx: &mut sqlx::PgConnection,
    e: &SuiteInboundEvent,
) -> Result<(), SuiteStoreError> {
    let written = sqlx::query(
        r#"INSERT INTO suite_inbound_events(link_id,
            event_id,
            user_id,
            event_type,
            occurred_at,
            payload_hash,
            replay,
            outcome,
            ledger_entry_id,
            received_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
            ON CONFLICT (link_id,event_id) DO UPDATE
            SET outcome=EXCLUDED.outcome,ledger_entry_id=EXCLUDED.ledger_entry_id
            WHERE suite_inbound_events.payload_hash=EXCLUDED.payload_hash"#,
    )
    .bind(e.link_id)
    .bind(&e.event_id)
    .bind(e.user_id)
    .bind(&e.event_type)
    .bind(e.occurred_at.to_sqlx())
    .bind(e.payload_hash.as_slice())
    .bind(e.replay)
    .bind(match e.outcome.outcome {
        AppliedOutcomeStatus::Granted => "granted",
        AppliedOutcomeStatus::NoRule => "no_rule",
        AppliedOutcomeStatus::Capped => "capped",
    })
    .bind(e.outcome.ledger_entry_id.as_deref())
    .bind(e.received_at.to_sqlx())
    .execute(&mut *tx)
    .await
    .map_err(storage)?
    .rows_affected();
    if written != 1 {
        return Err(SuiteStoreError::EventIdConflict);
    }
    store
        .record_received_in_transaction(tx, e.user_id, e.link_id, e.received_at)
        .await
}

pub(super) async fn record_received_in_transaction(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    id: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    changed(
        sqlx::query(
            r#"UPDATE suite_links SET last_received_at=$2,updated_at=$2 WHERE id=$1 AND user_id=$3"#,
        )
        .bind(id)
        .bind(now.to_sqlx())
        .bind(owner)
        .execute(&mut *tx)
        .await
        .map_err(storage)?
        .rows_affected(),
    )
}

pub(super) async fn deliveries(
    store: &PostgresSuiteLinkStore,
    owner: Uuid,
    id: Uuid,
    limit: u32,
) -> Result<Vec<SuiteDeliveryRecord>, SuiteStoreError> {
    store
        .find_link_for_owner(id, owner)
        .await?
        .ok_or(SuiteStoreError::NotFound)?;
    sqlx::query_as::<_, DeliveryRow>(
        r#"SELECT id,
            payload->'envelope'->>'type' AS event_type,
            status,
            attempts AS attempt_count,
            last_error,
            created_at,
            updated_at
            FROM job_outbox
            WHERE job_type='suite.events.deliver'
            AND payload->>'link_id'=$1
            ORDER BY created_at DESC,id DESC LIMIT $2"#,
    )
    .bind(id.to_string())
    .bind(i64::from(limit.min(20)))
    .fetch_all(&store.pool)
    .await
    .map_err(storage)?
    .into_iter()
    .map(|r| {
        Ok(SuiteDeliveryRecord {
            job_id: r.id,
            link_id: id,
            event_type: r.event_type,
            status: r.status,
            attempt_count: r.attempt_count.try_into().map_err(invalid)?,
            last_error_code: r.last_error,
            created_at: r.created_at.to_jiff(),
            updated_at: r.updated_at.to_jiff(),
        })
    })
    .collect()
}
