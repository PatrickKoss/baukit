//! Every statement of the archive on the `baukit_audit_*` tables.

use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Row as _};
use uuid::Uuid;

use super::{
    AuditArchiveError, ChainSegment, SegmentObject,
    chain_run::ChainKey,
    limits::{DUE_DAYS, HOLD_BACK_DAYS, HOT_DAYS, MAX_BATCH_BYTES, RUN_TIME, SPAN_DAYS},
};
use crate::{
    AuditChain, AuditError, StoredEntry, TenantId,
    postgres::{entry_from_row, head_from_row, to_i64},
    retention::count,
};

const MIGRATION: &str = "0003_baukit_audit_archive.sql";
const TABLES: [&str; 4] = [
    "baukit_audit_archive_chains",
    "baukit_audit_archive_segments",
    "baukit_audit_archive_objects",
    "baukit_audit_archived_consents",
];
const TRIGGERS: [&str; 4] = [
    "baukit_audit_archive_follow_head",
    "baukit_audit_archive_anchor_guard",
    "baukit_audit_archive_chains_guard",
    "baukit_audit_archive_segments_guard",
];

/// Computes the end of every archived consent of the subjects in the batch, over the entry rows and the
/// archived endings, by the rule of `consent_end!` in `crate::postgres`.
const END_CONSENTS: &str = "\
WITH ending AS ( \
    SELECT tenant_id, seq, subject, event_type, payload->>'purpose' AS purpose, occurred_at \
    FROM baukit_audit_entries \
    WHERE tenant_id IN ($1, $2) AND event_type IN ('consent_changed', 'subject_erased') \
      AND subject IN (SELECT subject FROM baukit_audit_archived_consents \
                      WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5) \
    UNION ALL \
    SELECT tenant_id, seq, subject, event_type, purpose, occurred_at \
    FROM baukit_audit_archived_consents \
    WHERE tenant_id IN ($1, $2) \
      AND subject IN (SELECT subject FROM baukit_audit_archived_consents \
                      WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5)) \
UPDATE baukit_audit_archived_consents AS entry \
SET ended_at = CASE entry.change WHEN 'withdrawn' THEN entry.occurred_at ELSE LEAST(entry.ended_at, ( \
    SELECT min(later.occurred_at) FROM ending AS later \
    WHERE later.subject = entry.subject \
      AND ((later.tenant_id = entry.tenant_id AND later.seq > entry.seq) \
        OR (entry.data_class = 'privacy' AND later.tenant_id = $2)) \
      AND (later.event_type = 'subject_erased' OR later.purpose = entry.purpose))) END \
WHERE entry.tenant_id IN ($1, $2) AND entry.event_type = 'consent_changed' \
  AND entry.subject IN (SELECT subject FROM baukit_audit_archived_consents \
                        WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5)";

/// What the last transaction of a run did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Committed {
    /// The segment is recorded and its entries left PostgreSQL.
    Stored,
    /// Retention changed the rows after the run read them. Nothing happened.
    Changed,
    /// The row no longer belongs to the run, or its time is over. Nothing happened.
    Lost,
}

/// The tables of the archive and the chains it takes entries from.
#[derive(Clone, Debug)]
pub(super) struct ArchiveTables {
    pool: PgPool,
}

impl ArchiveTables {
    /// Fails without the tables and triggers of the migration.
    pub(super) async fn open(pool: PgPool) -> Result<Self, AuditArchiveError> {
        let complete: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT FROM unnest($1::text[]) AS name WHERE to_regclass(name) IS NULL) \
             AND NOT EXISTS (SELECT FROM unnest($2::text[]) AS name WHERE NOT EXISTS ( \
               SELECT FROM pg_trigger WHERE tgname = name AND tgenabled <> 'D' \
                 AND tgrelid IN (to_regclass('baukit_audit_heads'), \
                   to_regclass('baukit_audit_archive_chains'), \
                   to_regclass('baukit_audit_archive_segments'))))",
        )
        .bind(TABLES.as_slice())
        .bind(TRIGGERS.as_slice())
        .fetch_one(&pool)
        .await?;
        if !complete {
            return Err(AuditArchiveError::MissingMigration(MIGRATION));
        }
        Ok(Self { pool })
    }

    /// Commits the row of a new run. Returns `false` while another run may still write.
    pub(super) async fn begin(
        &self,
        key: &ChainKey,
        segment: Uuid,
        copies: i64,
    ) -> Result<bool, AuditArchiveError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'abandoned' \
             WHERE tenant_id = $1 AND status = 'writing' AND deadline <= now()",
        )
        .bind(key.text())
        .execute(&mut *transaction)
        .await?;
        let inserted = sqlx::query(
            "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, copies, deadline) \
             VALUES ($1, $2, $3, 'writing', $4, now() + make_interval(secs => $5)) \
             ON CONFLICT DO NOTHING",
        )
        .bind(segment)
        .bind(key.chain.as_str())
        .bind(key.text())
        .bind(copies)
        .bind(RUN_TIME.as_secs_f64())
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(inserted == 1)
    }

    /// Reads the batch in one snapshot and checks its hashes.
    pub(super) async fn read(
        &self,
        key: &ChainKey,
        segment: Uuid,
        rows: i64,
    ) -> Result<Option<ChainSegment>, AuditArchiveError> {
        let read = sqlx::query(
            "SELECT * FROM ( \
               SELECT entry.*, entry.occurred_at < now() - make_interval(days => $3) \
                   AND entry.occurred_at < first_value(entry.occurred_at) OVER by_seq \
                       + make_interval(days => $4) AS due, \
                 sum(octet_length(entry.payload::text)) OVER by_seq AS size \
               FROM (SELECT entry.*, head.anchor_seq, head.anchor_prev_hash \
                     FROM baukit_audit_heads AS head \
                     JOIN baukit_audit_entries AS entry \
                       ON entry.tenant_id = head.tenant_id AND entry.seq >= head.anchor_seq \
                     WHERE head.tenant_id = $1 ORDER BY entry.seq LIMIT $2) AS entry \
               WINDOW by_seq AS (ORDER BY entry.seq)) AS entry \
             ORDER BY entry.seq",
        )
        .bind(key.text())
        .bind(rows)
        .bind(HOT_DAYS)
        .bind(SPAN_DAYS)
        .fetch_all(&self.pool)
        .await?;
        let mut entries: Vec<StoredEntry> = Vec::new();
        for row in &read {
            let due: bool = row.try_get("due")?;
            let size: Option<i64> = row.try_get("size")?;
            let fits = entries.is_empty() || size.unwrap_or_default() <= MAX_BATCH_BYTES;
            if !due || !fits {
                break;
            }
            entries.push(entry_from_row(&key.tenant, key.chain, row)?);
        }
        let (Some(start), false) = (read.first(), entries.is_empty()) else {
            return Ok(None);
        };
        let anchor: (i64, Vec<u8>) = (
            start.try_get("anchor_seq")?,
            start.try_get("anchor_prev_hash")?,
        );
        let segment = ChainSegment::new(segment, entries)?;
        let bounds = segment.bounds();
        if anchor != (to_i64(bounds.anchor_seq)?, bounds.anchor_prev_hash.to_vec()) {
            return Err(
                AuditError::Corrupt("the first entry of a chain does not fit its head").into(),
            );
        }
        Ok(Some(segment))
    }

    /// Records the segment and deletes exactly its entries, in one transaction.
    pub(super) async fn commit(
        &self,
        key: &ChainKey,
        segment: &ChainSegment,
        objects: &[SegmentObject],
    ) -> Result<Committed, AuditArchiveError> {
        let mut transaction = self.pool.begin().await?;
        if !lock_row(&mut transaction, segment.id()).await? {
            return Ok(Committed::Lost);
        }
        if !lock_heads(&mut transaction, key, segment).await? {
            return Ok(Committed::Changed);
        }
        record(&mut transaction, key, segment, objects).await?;
        if key.chain != AuditChain::Billing {
            record_consents(&mut transaction, key, segment).await?;
        }
        if !delete_entries(&mut transaction, key, segment).await? {
            return Ok(Committed::Changed);
        }
        transaction.commit().await?;
        Ok(Committed::Stored)
    }

    /// Gives up the row unless the segment is stored. The cleanup deletes its objects.
    pub(super) async fn give_up(&self, segment: Uuid) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'abandoned' \
             WHERE id = $1 AND status = 'writing'",
        )
        .bind(segment)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The due chain among `chains` with the oldest entry.
    pub(super) async fn oldest_due(
        &self,
        chains: &[AuditChain],
        skipped: &[String],
    ) -> Result<Option<ChainKey>, AuditArchiveError> {
        let mut oldest = None;
        for chain in chains {
            let row = sqlx::query(
                "SELECT tenant_id, oldest_at FROM baukit_audit_archive_chains \
                 WHERE kind = $1 AND oldest_at < now() - make_interval(days => $2) \
                   AND not_before <= now() AND tenant_id <> ALL($3) \
                 ORDER BY oldest_at LIMIT 1",
            )
            .bind(chain.as_str())
            .bind(DUE_DAYS)
            .bind(skipped)
            .fetch_optional(&self.pool)
            .await?;
            let Some(row) = row else { continue };
            let at = row.try_get::<SqlxTimestamp, _>("oldest_at")?.to_jiff();
            if oldest.as_ref().is_none_or(|(first, _)| at < *first) {
                let tenant = chain
                    .tenant_of(row.try_get("tenant_id")?)
                    .ok_or(AuditError::Corrupt("a chain key without its suffix"))?;
                let tenant = TenantId::new(tenant)?;
                oldest = Some((
                    at,
                    ChainKey {
                        tenant,
                        chain: *chain,
                    },
                ));
            }
        }
        Ok(oldest.map(|(_, key)| key))
    }

    /// Keeps the chain away from the runs of the next day.
    pub(super) async fn hold_back(&self, key: &ChainKey) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_chains SET not_before = now() + make_interval(days => $2) \
             WHERE tenant_id = $1",
        )
        .bind(key.text())
        .bind(HOLD_BACK_DAYS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Whether this run still owns its row, and its time is not over.
async fn lock_row(connection: &mut PgConnection, segment: Uuid) -> Result<bool, AuditArchiveError> {
    let writing: Option<bool> = sqlx::query_scalar(
        "SELECT status = 'writing' AND deadline > clock_timestamp() \
         FROM baukit_audit_archive_segments WHERE id = $1 FOR UPDATE",
    )
    .bind(segment)
    .fetch_optional(connection)
    .await?;
    Ok(writing == Some(true))
}

/// Whether the chain still begins where the segment does. An ending in one of the chains of a tenant can
/// belong to a consent in the other one, so a run on either locks both.
async fn lock_heads(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<bool, AuditArchiveError> {
    let locked: &[AuditChain] = match key.chain {
        AuditChain::Billing => &[AuditChain::Billing],
        AuditChain::Main | AuditChain::Consent => &[AuditChain::Consent, AuditChain::Main],
    };
    let mut starts_here = false;
    for chain in locked {
        let row = sqlx::query(
            "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
             WHERE tenant_id = $1 FOR UPDATE",
        )
        .bind(chain.key(&key.tenant))
        .fetch_optional(&mut *connection)
        .await?;
        let Some(row) = row else { continue };
        if *chain == key.chain {
            let head = head_from_row(&row)?;
            let bounds = segment.bounds();
            starts_here = (head.anchor_seq, head.anchor_prev_hash)
                == (bounds.anchor_seq, bounds.anchor_prev_hash);
        }
    }
    Ok(starts_here)
}

async fn record(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
    objects: &[SegmentObject],
) -> Result<(), AuditArchiveError> {
    let bounds = segment.bounds();
    let times = || segment.entries().iter().map(|entry| entry.occurred_at);
    let time = |at: Option<jiff::Timestamp>| -> Option<SqlxTimestamp> { at.map(|at| at.to_sqlx()) };
    sqlx::query(
        "UPDATE baukit_audit_archive_segments SET status = 'stored', first_seq = $2, \
         last_seq = $3, first_prev_hash = $4, last_hash = $5, first_at = $6, last_at = $7 \
         WHERE id = $1",
    )
    .bind(segment.id())
    .bind(to_i64(bounds.anchor_seq)?)
    .bind(to_i64(bounds.seq)?)
    .bind(bounds.anchor_prev_hash.as_slice())
    .bind(bounds.hash.as_slice())
    .bind(time(times().min()))
    .bind(time(times().max()))
    .execute(&mut *connection)
    .await?;
    for object in objects {
        sqlx::query(
            "INSERT INTO baukit_audit_archive_objects (segment, part, length, sha256) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(segment.id())
        .bind(object.part.as_str())
        .bind(to_i64(object.digest.length)?)
        .bind(object.digest.sha256.as_slice())
        .execute(&mut *connection)
        .await?;
    }
    sqlx::query(
        "UPDATE baukit_audit_archive_chains SET first_seq = $2, first_prev_hash = $3 \
         WHERE tenant_id = $1 AND first_seq IS NULL",
    )
    .bind(key.text())
    .bind(to_i64(bounds.anchor_seq)?)
    .bind(bounds.anchor_prev_hash.as_slice())
    .execute(connection)
    .await?;
    Ok(())
}

async fn record_consents(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<(), AuditArchiveError> {
    let chain = key.text();
    let (first, last) = seq_range(segment)?;
    let inserted = sqlx::query(
        "INSERT INTO baukit_audit_archived_consents \
           (tenant_id, seq, subject, event_type, data_class, purpose, change, occurred_at) \
         SELECT tenant_id, seq, subject, event_type, data_class, payload->>'purpose', \
           payload->>'change', occurred_at FROM baukit_audit_entries \
         WHERE tenant_id = $1 AND seq BETWEEN $2 AND $3 AND (event_type = 'subject_erased' \
           OR (event_type = 'consent_changed' AND payload IS NOT NULL))",
    )
    .bind(&chain)
    .bind(first)
    .bind(last)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(());
    }
    sqlx::query(END_CONSENTS)
        .bind(AuditChain::Main.key(&key.tenant))
        .bind(AuditChain::Consent.key(&key.tenant))
        .bind(&chain)
        .bind(first)
        .bind(last)
        .execute(connection)
        .await?;
    Ok(())
}

/// Whether the deleted rows are the entries of the segment, with the same payloads.
async fn delete_entries(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<bool, AuditArchiveError> {
    let chain = key.text();
    let (first, last) = seq_range(segment)?;
    let last_hash = segment.bounds().hash;
    sqlx::query(
        "UPDATE baukit_audit_heads SET anchor_seq = $2 + 1, anchor_prev_hash = $3 \
         WHERE tenant_id = $1",
    )
    .bind(&chain)
    .bind(last)
    .bind(last_hash.as_slice())
    .execute(&mut *connection)
    .await?;
    let deleted: (i64, i64, bool) = sqlx::query_as(
        "WITH deleted AS (DELETE FROM baukit_audit_entries \
           WHERE tenant_id = $1 AND seq BETWEEN $2 AND $3 RETURNING seq, payload, hash) \
         SELECT count(*), count(payload), coalesce(bool_or(seq = $3 AND hash = $4), false) \
         FROM deleted",
    )
    .bind(&chain)
    .bind(first)
    .bind(last)
    .bind(last_hash.as_slice())
    .fetch_one(connection)
    .await?;
    let payloads = segment
        .entries()
        .iter()
        .filter(|entry| entry.payload.is_some());
    let held = (
        to_i64(count(segment.entries().len()))?,
        to_i64(count(payloads.count()))?,
        true,
    );
    Ok(deleted == held)
}

fn seq_range(segment: &ChainSegment) -> Result<(i64, i64), AuditError> {
    let bounds = segment.bounds();
    Ok((to_i64(bounds.anchor_seq)?, to_i64(bounds.seq)?))
}
