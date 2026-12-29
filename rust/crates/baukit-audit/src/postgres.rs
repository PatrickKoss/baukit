use std::num::NonZeroU32;

use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{
    PgConnection, PgPool, Postgres, Row as _,
    postgres::{PgArguments, PgRow},
    query::Query,
};
use uuid::Uuid;

use crate::{
    AuditChain, AuditError, AuditEvent, AuditLog, ChainHead, DataClass, EVENT_VERSION,
    RetentionBatch, RetentionCursor, RetentionPolicy, RetentionWork, StoredEntry, SubjectRef,
    TenantId,
    canonical::{EntryHeader, GENESIS, Hash, chain_hash, payload_digest},
    postgres_events::{forget_in, pseudonym_in},
};

/// Selects when `later` ended the consent in `entry`, from the entries that match `$which`.
macro_rules! consent_end {
    ($which:literal) => {
        concat!(
            "(SELECT min(later.occurred_at) FROM baukit_audit_entries AS later WHERE ",
            $which,
            " AND later.subject = entry.subject AND (later.event_type = 'subject_erased' OR ( \
               later.event_type = 'consent_changed' \
               AND later.payload->>'purpose' = entry.payload->>'purpose')))"
        )
    };
}

/// Selects the archived end of a consent entry of version 1. The later entries of its own chain are rows as
/// long as it is one, so only an ending of the consent chain can be in the archive.
macro_rules! archived_consent_end {
    () => {
        "(SELECT min(later.occurred_at) FROM baukit_audit_archived_consents AS later \
           WHERE entry.data_class = 'privacy' AND later.tenant_id = $7 \
             AND later.subject = entry.subject \
             AND (later.event_type = 'subject_erased' OR later.purpose = entry.payload->>'purpose'))"
    };
}

/// Whether `entry` may go, given the cutoffs in `$2` to `$6`. `crate::expiry::may_go` makes the same decision.
///
/// The class column holds `privacy` for a consent entry of version 1, so the event type decides there. A
/// consent ends with the next decision of the account about the same purpose, or with its erasure. An active
/// one has no end, which makes the comparison `NULL`. An entry of version 1 lies in the main chain, and its end
/// can lie in the consent chain, whose key is `$7`. `$archived_end` selects one that is in the archive.
macro_rules! expired {
    ($archived_end:expr) => {
        concat!(
            "(CASE \
               WHEN entry.event_type = 'consent_changed' THEN entry.payload IS NULL OR $5 > ( \
                 CASE entry.payload->>'change' WHEN 'withdrawn' THEN entry.occurred_at ELSE LEAST(",
            consent_end!("later.tenant_id = entry.tenant_id AND later.seq > entry.seq"),
            ", ",
            consent_end!("entry.data_class = 'privacy' AND later.tenant_id = $7"),
            ", ",
            $archived_end,
            ") END) \
               WHEN entry.data_class = 'security' THEN entry.occurred_at < $2 \
               WHEN entry.data_class = 'privacy' THEN entry.occurred_at < $3 \
               WHEN entry.data_class = 'billing' THEN entry.occurred_at < $4 \
               WHEN entry.data_class = 'administration' THEN entry.occurred_at < $6 \
             END) IS TRUE"
        )
    };
}

/// What the condition of `expired!` binds.
struct Expiry {
    chain: String,
    cutoffs: [SqlxTimestamp; DataClass::ALL.len()],
    consent_chain: String,
}

impl Expiry {
    fn new(tenant: &TenantId, chain: AuditChain, policy: &RetentionPolicy, now: Timestamp) -> Self {
        Self {
            chain: chain.key(tenant),
            cutoffs: DataClass::ALL.map(|class| policy.cutoff(class, now).to_sqlx()),
            consent_chain: AuditChain::Consent.key(tenant),
        }
    }

    /// Binds `$1` to `$7`.
    fn bind(&self, sql: &'static str) -> Query<'_, Postgres, PgArguments> {
        self.cutoffs
            .iter()
            .fold(sqlx::query(sql).bind(&self.chain), |query, cutoff| {
                query.bind(cutoff)
            })
            .bind(&self.consent_chain)
    }
}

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
/// Appends to one chain serialize on its head row. A transaction that writes to more than one chain does so in
/// the order billing, consent, main, or two of them can block each other.
///
/// An erasure of a subject with consent entries goes to the consent chain and then to the main chain, because
/// the main chain drops its entry years before the consent may go. The entry of the main chain is returned.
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
    if let AuditEvent::SubjectErased { subject, .. } = event
        && has_consents(connection, tenant, *subject).await?
    {
        append_to(connection, tenant, AuditChain::Consent, event, occurred_at).await?;
    }
    let chain = AuditChain::of(event.data_class());
    append_to(connection, tenant, chain, event, occurred_at).await
}

/// Whether the consent chain of the subject has a consent, as an entry row or in the archive.
async fn has_consents(
    connection: &mut PgConnection,
    tenant: &TenantId,
    subject: SubjectRef,
) -> Result<bool, AuditError> {
    let archived = has_archive(connection, &AuditChain::Consent.key(tenant)).await?;
    finds_consents(connection, tenant, subject, archived).await
}

pub(crate) async fn finds_consents(
    connection: &mut PgConnection,
    tenant: &TenantId,
    subject: SubjectRef,
    archived: bool,
) -> Result<bool, AuditError> {
    let sql = if archived {
        "SELECT EXISTS (SELECT 1 FROM baukit_audit_entries \
         WHERE tenant_id = $1 AND subject = $2 AND event_type = 'consent_changed') \
         OR EXISTS (SELECT 1 FROM baukit_audit_archived_consents \
         WHERE tenant_id = $1 AND subject = $2 AND event_type = 'consent_changed')"
    } else {
        "SELECT EXISTS (SELECT 1 FROM baukit_audit_entries \
         WHERE tenant_id = $1 AND subject = $2 AND event_type = 'consent_changed')"
    };
    Ok(sqlx::query_scalar(sql)
        .bind(AuditChain::Consent.key(tenant))
        .bind(subject.as_uuid())
        .fetch_one(connection)
        .await?)
}

/// Whether a segment of the archive holds the start of the chain. The archive comes with a later migration,
/// which a product may not have yet.
pub(crate) async fn has_archive(
    connection: &mut PgConnection,
    chain: &str,
) -> Result<bool, AuditError> {
    let migrated: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('baukit_audit_archive_started(text)') IS NOT NULL",
    )
    .fetch_one(&mut *connection)
    .await?;
    if !migrated {
        return Ok(false);
    }
    Ok(
        sqlx::query_scalar("SELECT baukit_audit_archive_started($1)")
            .bind(chain)
            .fetch_one(connection)
            .await?,
    )
}

/// Locks the head of the chain and returns its last `seq` and hash. The first entry of a tenant also creates
/// the head of the main chain, so the list of tenants reads main chains only.
async fn lock_head(
    connection: &mut PgConnection,
    tenant: &TenantId,
    key: &str,
) -> Result<(u64, Hash), AuditError> {
    sqlx::query(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         VALUES ($1, 0, $3, 1, $3), ($2, 0, $3, 1, $3) ON CONFLICT (tenant_id) DO NOTHING",
    )
    .bind(tenant.as_str())
    .bind(key)
    .bind(GENESIS.as_slice())
    .execute(&mut *connection)
    .await?;
    let head =
        sqlx::query("SELECT seq, hash FROM baukit_audit_heads WHERE tenant_id = $1 FOR UPDATE")
            .bind(key)
            .fetch_one(&mut *connection)
            .await?;
    Ok((
        to_u64(head.try_get("seq")?)?,
        to_hash(&head.try_get::<Vec<u8>, _>("hash")?)?,
    ))
}

pub(crate) async fn append_to(
    connection: &mut PgConnection,
    tenant: &TenantId,
    chain: AuditChain,
    event: &AuditEvent,
    occurred_at: Timestamp,
) -> Result<StoredEntry, AuditError> {
    let key = chain.key(tenant);
    let (prev_seq, prev_hash) = lock_head(connection, tenant, &key).await?;
    let occurred_at = truncate_to_micros(occurred_at)?;
    let seq = prev_seq.saturating_add(1);
    let header = EntryHeader {
        tenant,
        chain,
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
    .bind(&key)
    .bind(seq_sql)
    .bind(occurred_at.to_sqlx())
    .bind(header.data_class.as_str())
    .bind(header.event_type)
    .bind(i64::from(EVENT_VERSION))
    .bind(header.subject.map(|subject| subject.as_uuid()))
    .bind(&payload)
    .bind(header.payload_digest.as_slice())
    .bind(prev_hash.as_slice())
    .bind(hash.as_slice())
    .execute(&mut *connection)
    .await?;
    sqlx::query("UPDATE baukit_audit_heads SET seq = $2, hash = $3 WHERE tenant_id = $1")
        .bind(&key)
        .bind(seq_sql)
        .bind(hash.as_slice())
        .execute(&mut *connection)
        .await?;
    Ok(StoredEntry {
        tenant: tenant.clone(),
        chain,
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
        chain: AuditChain,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        let rows = sqlx::query(
            "SELECT seq, occurred_at, data_class, event_type, event_version, subject, \
             payload, payload_digest, prev_hash, hash FROM baukit_audit_entries \
             WHERE tenant_id = $1 AND seq > $2 ORDER BY seq LIMIT $3",
        )
        .bind(chain.key(tenant))
        .bind(to_i64(after_seq)?)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| entry_from_row(tenant, chain, row))
            .collect()
    }

    async fn head(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
    ) -> Result<Option<ChainHead>, AuditError> {
        let row = sqlx::query(
            "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
             WHERE tenant_id = $1",
        )
        .bind(chain.key(tenant))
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
             WHERE ($1::text IS NULL OR tenant_id > $1) \
             AND right(tenant_id, 8) NOT IN ('#consent', '#billing') ORDER BY tenant_id LIMIT $2",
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
        let mut connection = self.pool.acquire().await?;
        pseudonym_in(&mut connection, tenant, external_id).await
    }

    async fn forget_subject(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<bool, AuditError> {
        let mut connection = self.pool.acquire().await?;
        forget_in(&mut connection, tenant, external_id).await
    }

    async fn retain_batch(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        from: RetentionCursor,
        limit: NonZeroU32,
    ) -> Result<RetentionBatch, AuditError> {
        let expiry = Expiry::new(tenant, from.chain, policy, now);
        match from.work {
            RetentionWork::Redact { after_seq } => {
                let redacted = redact(&self.pool, &expiry, after_seq, limit).await?;
                Ok(from.after_redacting(&redacted, limit))
            }
            RetentionWork::Delete => {
                let mut transaction = self.pool.begin().await?;
                let deleted = delete_expired_start(&mut transaction, &expiry, limit).await?;
                transaction.commit().await?;
                Ok(from.after_deleting(deleted, limit))
            }
        }
    }
}

macro_rules! redact {
    ($archived_end:expr) => {
        concat!(
            "WITH batch AS MATERIALIZED ( \
               SELECT entry.seq FROM baukit_audit_entries AS entry \
               WHERE entry.tenant_id = $1 AND entry.seq > $8 AND entry.payload IS NOT NULL AND ",
            expired!($archived_end),
            " ORDER BY entry.seq LIMIT $9 FOR UPDATE OF entry) \
             UPDATE baukit_audit_entries SET payload = NULL \
             WHERE tenant_id = $1 AND payload IS NOT NULL AND seq IN (SELECT seq FROM batch) \
             RETURNING seq",
        )
    };
}

macro_rules! first_kept {
    ($archived_end:expr) => {
        concat!(
            "SELECT seq, prev_hash FROM ( \
           SELECT entry.*, row_number() OVER (ORDER BY entry.seq) AS place \
           FROM baukit_audit_entries AS entry WHERE entry.tenant_id = $1 AND entry.seq >= $8 \
           ORDER BY entry.seq LIMIT $9) AS entry \
         WHERE entry.place = $9 OR NOT ",
            expired!($archived_end),
            " ORDER BY entry.seq LIMIT 1",
        )
    };
}

/// Holds no lock on the head, so appends go on while it looks for expired payloads. Returns the redacted `seq`
/// numbers in ascending order.
async fn redact(
    pool: &PgPool,
    expiry: &Expiry,
    after_seq: u64,
    limit: NonZeroU32,
) -> Result<Vec<u64>, AuditError> {
    let mut connection = pool.acquire().await?;
    let sql = if has_archive(&mut connection, &expiry.consent_chain).await? {
        redact!(archived_consent_end!())
    } else {
        redact!("NULL::timestamptz")
    };
    let rows = expiry
        .bind(sql)
        .bind(to_i64(after_seq)?)
        .bind(i64::from(limit.get()))
        .fetch_all(&mut *connection)
        .await?;
    let mut redacted = rows
        .iter()
        .map(|row| to_u64(row.try_get("seq")?))
        .collect::<Result<Vec<_>, _>>()?;
    redacted.sort_unstable();
    Ok(redacted)
}

/// Returns the number of deleted rows. The rows of a chain with an archive leave only through a segment, or the
/// chain would have a hole.
async fn delete_expired_start(
    connection: &mut PgConnection,
    expiry: &Expiry,
    limit: NonZeroU32,
) -> Result<u64, AuditError> {
    let Some(head) = sqlx::query(
        "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
         WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(&expiry.chain)
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(0);
    };
    if has_archive(connection, &expiry.chain).await? {
        return Ok(0);
    }
    let head = head_from_row(&head)?;
    let limit = i64::from(limit.get());
    let sql = if has_archive(connection, &expiry.consent_chain).await? {
        first_kept!(archived_consent_end!())
    } else {
        first_kept!("NULL::timestamptz")
    };
    let first_kept = expiry
        .bind(sql)
        .bind(to_i64(head.anchor_seq)?)
        .bind(limit.saturating_add(1))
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
        return Ok(0);
    }
    let anchor_sql = to_i64(anchor_seq)?;
    sqlx::query(
        "UPDATE baukit_audit_heads SET anchor_seq = $2, anchor_prev_hash = $3 WHERE tenant_id = $1",
    )
    .bind(&expiry.chain)
    .bind(anchor_sql)
    .bind(anchor_prev_hash.as_slice())
    .execute(&mut *connection)
    .await?;
    Ok(
        sqlx::query("DELETE FROM baukit_audit_entries WHERE tenant_id = $1 AND seq < $2")
            .bind(&expiry.chain)
            .bind(anchor_sql)
            .execute(&mut *connection)
            .await?
            .rows_affected(),
    )
}

pub(crate) fn entry_from_row(
    tenant: &TenantId,
    chain: AuditChain,
    row: &PgRow,
) -> Result<StoredEntry, AuditError> {
    let occurred_at: SqlxTimestamp = row.try_get("occurred_at")?;
    let data_class: String = row.try_get("data_class")?;
    let event_version: i64 = row.try_get("event_version")?;
    let subject: Option<Uuid> = row.try_get("subject")?;
    Ok(StoredEntry {
        tenant: tenant.clone(),
        chain,
        seq: to_u64(row.try_get("seq")?)?,
        occurred_at: occurred_at.to_jiff(),
        data_class: DataClass::parse(&data_class)?,
        event_type: row.try_get("event_type")?,
        event_version: u32::try_from(event_version)
            .map_err(|_| AuditError::Corrupt("event version out of range"))?,
        subject: subject.map(SubjectRef::from_uuid),
        payload: row.try_get("payload")?,
        payload_digest: to_hash(&row.try_get::<Vec<u8>, _>("payload_digest")?)?,
        prev_hash: to_hash(&row.try_get::<Vec<u8>, _>("prev_hash")?)?,
        hash: to_hash(&row.try_get::<Vec<u8>, _>("hash")?)?,
    })
}

pub(crate) fn head_from_row(row: &PgRow) -> Result<ChainHead, AuditError> {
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

pub(crate) fn to_i64(value: u64) -> Result<i64, AuditError> {
    i64::try_from(value).map_err(|_| AuditError::InvalidInput("sequence number out of range"))
}

fn truncate_to_micros(at: Timestamp) -> Result<Timestamp, AuditError> {
    Timestamp::from_microsecond(at.as_microsecond())
        .map_err(|_| AuditError::InvalidInput("timestamp out of range"))
}
