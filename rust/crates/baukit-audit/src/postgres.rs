use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use crate::{
    AuditError, AuditEvent, AuditLog, ChainHead, DataClass, EVENT_VERSION, RetentionOutcome,
    RetentionPolicy, StoredEntry, SubjectRef, TenantId,
    canonical::{EntryHeader, GENESIS, Hash, chain_hash, payload_digest},
};

/// [`AuditLog`] on the `baukit_audit_*` tables.
#[derive(Clone, Debug)]
pub struct PostgresAuditLog {
    pool: PgPool,
}

impl PostgresAuditLog {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// Appends inside the caller's transaction, so the audit entry commits with the change it records.
/// Appends for one tenant serialize on the tenant's head row.
///
/// # Errors
///
/// [`AuditError::Store`] when a statement fails, [`AuditError::Corrupt`] when the head is
/// unreadable, and [`AuditError::InvalidInput`] when the event cannot be encoded.
pub async fn append_in_transaction(
    connection: &mut PgConnection,
    tenant: &TenantId,
    event: &AuditEvent,
    occurred_at: Timestamp,
) -> Result<StoredEntry, AuditError> {
    sqlx::query(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         VALUES ($1, 0, $2, 1, $2) ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant.as_str())
    .bind(GENESIS.as_slice())
    .execute(&mut *connection)
    .await?;
    let head =
        sqlx::query("SELECT seq, hash FROM baukit_audit_heads WHERE tenant_id = $1 FOR UPDATE")
            .bind(tenant.as_str())
            .fetch_one(&mut *connection)
            .await?;
    let prev_seq = to_u64(head.try_get("seq")?)?;
    let prev_hash = to_hash(&head.try_get::<Vec<u8>, _>("hash")?)?;
    let occurred_at = truncate_to_micros(occurred_at)?;
    let seq = prev_seq.saturating_add(1);
    let header = EntryHeader {
        tenant,
        seq,
        occurred_at,
        data_class: event.data_class(),
        event_type: event.event_type(),
        event_version: EVENT_VERSION,
        subject: event.subject(),
        payload_digest: payload_digest(event)?,
    };
    let hash = chain_hash(&prev_hash, &header)?;
    let payload =
        serde_json::to_value(event).map_err(|_| AuditError::InvalidInput("event is not JSON"))?;
    let seq_sql = to_i64(seq)?;
    sqlx::query(
        "INSERT INTO baukit_audit_entries (tenant_id, seq, occurred_at, data_class, event_type, \
         event_version, subject, payload, payload_digest, prev_hash, hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(tenant.as_str())
    .bind(seq_sql)
    .bind(occurred_at.to_sqlx())
    .bind(header.data_class.as_str())
    .bind(header.event_type)
    .bind(i32::try_from(EVENT_VERSION).map_err(|_| AuditError::InvalidInput("event version"))?)
    .bind(header.subject.map(|subject| subject.as_uuid()))
    .bind(&payload)
    .bind(header.payload_digest.as_slice())
    .bind(prev_hash.as_slice())
    .bind(hash.as_slice())
    .execute(&mut *connection)
    .await?;
    sqlx::query("UPDATE baukit_audit_heads SET seq = $2, hash = $3 WHERE tenant_id = $1")
        .bind(tenant.as_str())
        .bind(seq_sql)
        .bind(hash.as_slice())
        .execute(&mut *connection)
        .await?;
    Ok(StoredEntry {
        tenant: tenant.clone(),
        seq,
        occurred_at,
        data_class: header.data_class,
        event_type: header.event_type.to_owned(),
        event_version: EVENT_VERSION,
        subject: header.subject,
        payload: Some(payload),
        payload_digest: header.payload_digest,
        prev_hash,
        hash,
    })
}

impl AuditLog for PostgresAuditLog {
    async fn append(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> Result<StoredEntry, AuditError> {
        let mut transaction = self.pool.begin().await?;
        let entry = append_in_transaction(&mut transaction, tenant, event, occurred_at).await?;
        transaction.commit().await?;
        Ok(entry)
    }

    async fn entries(
        &self,
        tenant: &TenantId,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let rows = sqlx::query(
            "SELECT tenant_id, seq, occurred_at, data_class, event_type, event_version, subject, \
             payload, payload_digest, prev_hash, hash FROM baukit_audit_entries \
             WHERE tenant_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        )
        .bind(tenant.as_str())
        .bind(to_i64(after_seq)?)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    async fn head(&self, tenant: &TenantId) -> Result<Option<ChainHead>, AuditError> {
        let row = sqlx::query(
            "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
             WHERE tenant_id = $1",
        )
        .bind(tenant.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(head_from_row).transpose()
    }

    async fn tenants(
        &self,
        after: Option<&TenantId>,
        limit: u32,
    ) -> Result<Vec<TenantId>, AuditError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT tenant_id FROM baukit_audit_heads \
             WHERE $1::text IS NULL OR tenant_id > $1 ORDER BY tenant_id LIMIT $2",
        )
        .bind(after.map(TenantId::as_str))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(|tenant| TenantId::new(tenant)).collect()
    }

    async fn pseudonym(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<SubjectRef, AuditError> {
        sqlx::query(
            "INSERT INTO baukit_audit_subjects (tenant_id, subject, external_id) \
             VALUES ($1, $2, $3) ON CONFLICT (tenant_id, external_id) DO NOTHING",
        )
        .bind(tenant.as_str())
        .bind(Uuid::new_v4())
        .bind(external_id)
        .execute(&self.pool)
        .await?;
        let subject: Uuid = sqlx::query_scalar(
            "SELECT subject FROM baukit_audit_subjects WHERE tenant_id = $1 AND external_id = $2",
        )
        .bind(tenant.as_str())
        .bind(external_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(SubjectRef::from_uuid(subject))
    }

    async fn forget_subject(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<bool, AuditError> {
        let result = sqlx::query(
            "DELETE FROM baukit_audit_subjects WHERE tenant_id = $1 AND external_id = $2",
        )
        .bind(tenant.as_str())
        .bind(external_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn apply_retention(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> Result<RetentionOutcome, AuditError> {
        let mut transaction = self.pool.begin().await?;
        let outcome = retain(&mut transaction, tenant, policy, now).await?;
        transaction.commit().await?;
        Ok(outcome)
    }
}

async fn retain(
    connection: &mut PgConnection,
    tenant: &TenantId,
    policy: &RetentionPolicy,
    now: Timestamp,
) -> Result<RetentionOutcome, AuditError> {
    let Some(head) = sqlx::query(
        "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
         WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(tenant.as_str())
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(RetentionOutcome::default());
    };
    let head = head_from_row(&head)?;
    let cutoffs = DataClass::ALL.map(|class| policy.cutoff(class, now).to_sqlx());
    let [security, privacy, administration] = cutoffs;
    let redacted = sqlx::query(
        "UPDATE baukit_audit_entries SET payload = NULL \
         WHERE tenant_id = $1 AND payload IS NOT NULL AND ( \
           (data_class = 'security' AND occurred_at < $2) OR \
           (data_class = 'privacy' AND occurred_at < $3) OR \
           (data_class = 'administration' AND occurred_at < $4))",
    )
    .bind(tenant.as_str())
    .bind(security)
    .bind(privacy)
    .bind(administration)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    let first_kept = sqlx::query(
        "SELECT seq, prev_hash FROM baukit_audit_entries \
         WHERE tenant_id = $1 AND NOT ( \
           (data_class = 'security' AND occurred_at < $2) OR \
           (data_class = 'privacy' AND occurred_at < $3) OR \
           (data_class = 'administration' AND occurred_at < $4)) \
         ORDER BY seq LIMIT 1",
    )
    .bind(tenant.as_str())
    .bind(security)
    .bind(privacy)
    .bind(administration)
    .fetch_optional(&mut *connection)
    .await?;
    let (anchor_seq, anchor_prev_hash) = match first_kept {
        Some(row) => (
            to_u64(row.try_get("seq")?)?,
            to_hash(&row.try_get::<Vec<u8>, _>("prev_hash")?)?,
        ),
        None => (head.seq.saturating_add(1), head.hash),
    };
    if anchor_seq <= head.anchor_seq {
        return Ok(RetentionOutcome {
            redacted,
            deleted: 0,
            anchor_seq: head.anchor_seq,
        });
    }
    let anchor_sql = to_i64(anchor_seq)?;
    sqlx::query(
        "UPDATE baukit_audit_heads SET anchor_seq = $2, anchor_prev_hash = $3 WHERE tenant_id = $1",
    )
    .bind(tenant.as_str())
    .bind(anchor_sql)
    .bind(anchor_prev_hash.as_slice())
    .execute(&mut *connection)
    .await?;
    let deleted = sqlx::query("DELETE FROM baukit_audit_entries WHERE tenant_id = $1 AND seq < $2")
        .bind(tenant.as_str())
        .bind(anchor_sql)
        .execute(&mut *connection)
        .await?
        .rows_affected();
    Ok(RetentionOutcome {
        redacted,
        deleted,
        anchor_seq,
    })
}

fn entry_from_row(row: &PgRow) -> Result<StoredEntry, AuditError> {
    let tenant: String = row.try_get("tenant_id")?;
    let occurred_at: SqlxTimestamp = row.try_get("occurred_at")?;
    let data_class: String = row.try_get("data_class")?;
    let event_version: i32 = row.try_get("event_version")?;
    let subject: Option<Uuid> = row.try_get("subject")?;
    Ok(StoredEntry {
        tenant: TenantId::new(&tenant)?,
        seq: to_u64(row.try_get("seq")?)?,
        occurred_at: occurred_at.to_jiff(),
        data_class: DataClass::parse(&data_class)?,
        event_type: row.try_get("event_type")?,
        event_version: u32::try_from(event_version)
            .map_err(|_| AuditError::Corrupt("negative event version"))?,
        subject: subject.map(SubjectRef::from_uuid),
        payload: row.try_get("payload")?,
        payload_digest: to_hash(&row.try_get::<Vec<u8>, _>("payload_digest")?)?,
        prev_hash: to_hash(&row.try_get::<Vec<u8>, _>("prev_hash")?)?,
        hash: to_hash(&row.try_get::<Vec<u8>, _>("hash")?)?,
    })
}

fn head_from_row(row: &PgRow) -> Result<ChainHead, AuditError> {
    Ok(ChainHead {
        seq: to_u64(row.try_get("seq")?)?,
        hash: to_hash(&row.try_get::<Vec<u8>, _>("hash")?)?,
        anchor_seq: to_u64(row.try_get("anchor_seq")?)?,
        anchor_prev_hash: to_hash(&row.try_get::<Vec<u8>, _>("anchor_prev_hash")?)?,
    })
}

fn to_hash(bytes: &[u8]) -> Result<Hash, AuditError> {
    Hash::try_from(bytes).map_err(|_| AuditError::Corrupt("hash is not 32 bytes"))
}

fn to_u64(value: i64) -> Result<u64, AuditError> {
    u64::try_from(value).map_err(|_| AuditError::Corrupt("negative sequence number"))
}

fn to_i64(value: u64) -> Result<i64, AuditError> {
    i64::try_from(value).map_err(|_| AuditError::InvalidInput("sequence number out of range"))
}

fn truncate_to_micros(at: Timestamp) -> Result<Timestamp, AuditError> {
    Timestamp::from_microsecond(at.as_microsecond())
        .map_err(|_| AuditError::InvalidInput("timestamp out of range"))
}
