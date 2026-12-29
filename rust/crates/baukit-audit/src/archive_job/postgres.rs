//! Every statement of the archive on the `baukit_audit_*` tables.

use std::collections::BTreeSet;

use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Row as _};
use uuid::Uuid;

use super::{
    AuditArchiveError, ChainSegment, SegmentKind, SegmentObject, SegmentPart,
    chain_run::ChainKey,
    limits::{DUE_DAYS, HOLD_BACK_DAYS, HOT_DAYS, MAX_BATCH_BYTES, RUN_TIME, SPAN_DAYS},
};
use crate::{
    AuditChain, AuditError, DataClass, GENESIS, StoredEntry,
    chain::{CONSENT_CHANGED, SUBJECT_ERASED},
    postgres::{entry_from_row, head_from_row, to_i64},
    retention::count,
};

const MIGRATION: &str = "0003_baukit_audit_archive.sql";
const TABLES: [&str; 5] = [
    "baukit_audit_archive_chains",
    "baukit_audit_archive_segments",
    "baukit_audit_archive_objects",
    "baukit_audit_archived_consents",
    "baukit_audit_archive_owners",
];
/// What the login of the job needs beside `SELECT`, which every one of these tables needs too.
const RIGHTS: &[(&str, &[&str])] = &[
    ("baukit_audit_heads", &["INSERT", "UPDATE"]),
    ("baukit_audit_entries", &["DELETE"]),
    ("baukit_audit_archive_chains", &["UPDATE"]),
    (
        "baukit_audit_archive_segments",
        &["INSERT", "UPDATE", "DELETE"],
    ),
    (
        "baukit_audit_archive_objects",
        &["INSERT", "UPDATE", "DELETE"],
    ),
    (
        "baukit_audit_archived_consents",
        &["INSERT", "UPDATE", "DELETE"],
    ),
    ("baukit_audit_archive_owners", &["INSERT", "UPDATE"]),
];
const TRIGGERS: [&str; 5] = [
    "baukit_audit_archive_follow_head",
    "baukit_audit_archive_anchor_guard",
    "baukit_audit_archive_end_consents",
    "baukit_audit_archive_chains_guard",
    "baukit_audit_archive_segments_guard",
];

/// Copies the consents and erasures of a batch.
pub(super) const RECORD_CONSENTS: &str = "\
INSERT INTO baukit_audit_archived_consents \
  (tenant_id, seq, subject, event_type, data_class, purpose, change, occurred_at) \
SELECT tenant_id, seq, subject, event_type, data_class, payload->>'purpose', \
  payload->>'change', occurred_at FROM baukit_audit_entries \
WHERE tenant_id = $1 AND seq BETWEEN $2 AND $3 AND (event_type = 'subject_erased' \
  OR (event_type = 'consent_changed' AND payload IS NOT NULL))";

/// Computes the end of every archived consent of the subjects `$6`, over the entry rows and the archived
/// endings, by the rule of `consent_end!` in `crate::postgres`. An erasure in the main chain also ends the
/// consents of the consent chain that were given up to its time. One sort for each window keeps the work in
/// proportion to the rows of these subjects, however many of them one subject has.
pub(super) const END_CONSENTS: &str = "\
WITH entry AS ( \
    SELECT tenant_id, seq, subject, event_type, payload->>'purpose' AS purpose, occurred_at, \
      NULL AS change, NULL AS data_class, NULL::timestamptz AS ended_at, false AS archived \
    FROM baukit_audit_entries \
    WHERE tenant_id IN ($1, $2) AND subject = ANY($6) \
      AND event_type IN ('consent_changed', 'subject_erased') \
      AND NOT (tenant_id = $3 AND seq BETWEEN $4 AND $5) \
    UNION ALL \
    SELECT tenant_id, seq, subject, event_type, purpose, occurred_at, change, data_class, ended_at, true \
    FROM baukit_audit_archived_consents \
    WHERE tenant_id IN ($1, $2) AND subject = ANY($6)), \
following AS ( \
    SELECT *, \
      min(occurred_at) FILTER (WHERE event_type = 'consent_changed') OVER ( \
        PARTITION BY tenant_id, subject, purpose ORDER BY seq DESC \
        ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS decided_at, \
      min(occurred_at) FILTER (WHERE event_type = 'subject_erased') OVER ( \
        PARTITION BY tenant_id, subject ORDER BY seq DESC \
        ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS erased_at, \
      min(occurred_at) FILTER (WHERE event_type = 'consent_changed' AND tenant_id = $2) OVER ( \
        PARTITION BY subject, purpose) AS decided_in_consents_at, \
      min(occurred_at) FILTER (WHERE event_type = 'subject_erased' AND tenant_id = $2) OVER ( \
        PARTITION BY subject) AS erased_in_consents_at, \
      min(occurred_at) FILTER (WHERE event_type = 'subject_erased' AND tenant_id = $1) OVER ( \
        PARTITION BY subject ORDER BY occurred_at DESC \
        RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS erased_in_main_at \
    FROM entry), \
consent AS ( \
    SELECT tenant_id, seq, ended_at AS known, \
      CASE WHEN change = 'withdrawn' THEN occurred_at \
        WHEN data_class = 'privacy' THEN LEAST(ended_at, decided_at, erased_at, \
          decided_in_consents_at, erased_in_consents_at) \
        ELSE LEAST(ended_at, decided_at, erased_at, erased_in_main_at) END AS ended_at \
    FROM following WHERE archived AND event_type = 'consent_changed') \
UPDATE baukit_audit_archived_consents AS archived SET ended_at = consent.ended_at \
FROM consent WHERE consent.ended_at IS DISTINCT FROM consent.known \
  AND archived.tenant_id = consent.tenant_id AND archived.seq = consent.seq";

/// What the last transaction of a run did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Committed {
    /// The segment is recorded and so many entries left PostgreSQL.
    Stored(u64),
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
    /// Fails without the tables and triggers of the migration, or without a right on them.
    pub(super) async fn open(pool: PgPool) -> Result<Self, AuditArchiveError> {
        let complete: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT FROM unnest($1::text[]) AS name WHERE to_regclass(name) IS NULL) \
             AND NOT EXISTS (SELECT FROM unnest($2::text[]) AS name WHERE NOT EXISTS ( \
               SELECT FROM pg_trigger WHERE tgname = name AND tgenabled <> 'D' \
                 AND tgrelid IN (to_regclass('baukit_audit_heads'), to_regclass('baukit_audit_entries'), \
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
        require_rights(&pool, RIGHTS).await?;
        Ok(Self { pool })
    }

    pub(super) const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Commits the row of a new run on a chain, or on the activity log without `chain`. Returns `false`
    /// while another run may still write.
    pub(super) async fn begin(
        &self,
        kind: SegmentKind,
        chain: Option<&str>,
        segment: Uuid,
        stores: &[String],
    ) -> Result<bool, AuditArchiveError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'abandoned' \
             WHERE kind = $1 AND tenant_id IS NOT DISTINCT FROM $2 AND status = 'writing' \
               AND deadline <= now()",
        )
        .bind(kind.as_str())
        .bind(chain)
        .execute(&mut *transaction)
        .await?;
        let inserted = sqlx::query(
            "INSERT INTO baukit_audit_archive_segments (id, kind, tenant_id, status, stores, deadline) \
             VALUES ($1, $2, $3, 'writing', $4, now() + make_interval(secs => $5)) \
             ON CONFLICT DO NOTHING",
        )
        .bind(segment)
        .bind(kind.as_str())
        .bind(chain)
        .bind(stores)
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
        Ok(Committed::Stored(count(segment.entries().len())))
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

    /// The key of the due chain among `chains` with the oldest entry.
    pub(super) async fn oldest_due(
        &self,
        chains: &[AuditChain],
        skipped: &[String],
    ) -> Result<Option<(String, AuditChain)>, AuditArchiveError> {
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
                oldest = Some((at, (row.try_get("tenant_id")?, *chain)));
            }
        }
        Ok(oldest.map(|(_, key)| key))
    }

    /// The age in seconds of the oldest due entry among `chains`, and in the chains with an archive, also of
    /// another kind. Their retention waits for the archive.
    pub(super) async fn oldest_due_age(
        &self,
        chains: &[AuditChain],
    ) -> Result<Option<f64>, AuditArchiveError> {
        let kinds: Vec<&str> = chains.iter().map(|chain| chain.as_str()).collect();
        Ok(sqlx::query_scalar(
            "SELECT extract(epoch FROM now() - min(oldest_at))::float8 FROM baukit_audit_archive_chains \
             WHERE (kind = ANY ($1) OR first_seq IS NOT NULL) \
               AND oldest_at < now() - make_interval(days => $2)",
        )
        .bind(kinds)
        .bind(DUE_DAYS)
        .fetch_one(&self.pool)
        .await?)
    }

    /// How many chains begin with an entry of a later day. They are not due before that time has passed.
    pub(super) async fn in_future(&self) -> Result<i64, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM baukit_audit_archive_chains \
             WHERE oldest_at > now() + make_interval(days => 1)",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Keeps the chain with this key away from the runs of the next day.
    pub(super) async fn hold_back(&self, key: &str) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_chains SET not_before = now() + make_interval(days => $2) \
             WHERE tenant_id = $1",
        )
        .bind(key)
        .bind(HOLD_BACK_DAYS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Names the first right on a table that the login lacks. A right on one column of a table is enough here.
pub(super) async fn require_rights(
    pool: &PgPool,
    rights: &[(&str, &[&str])],
) -> Result<(), AuditArchiveError> {
    let (tables, needed): (Vec<&str>, Vec<&str>) = rights
        .iter()
        .flat_map(|(table, rights)| {
            let rights = ["SELECT"].into_iter().chain(rights.iter().copied());
            rights.map(|right| (*table, right))
        })
        .unzip();
    let missing: Option<String> = sqlx::query_scalar(
        "SELECT needed.privilege || ' on ' || needed.name \
         FROM unnest($1::text[], $2::text[]) AS needed(name, privilege) \
         WHERE NOT CASE needed.privilege WHEN 'DELETE' \
           THEN has_table_privilege(to_regclass(needed.name), needed.privilege) \
           ELSE has_any_column_privilege(to_regclass(needed.name), needed.privilege) END \
         LIMIT 1",
    )
    .bind(tables)
    .bind(needed)
    .fetch_optional(pool)
    .await?;
    missing.map_or(Ok(()), |right| Err(AuditArchiveError::MissingRight(right)))
}

/// Whether this run still owns its row, and its time is not over.
pub(super) async fn lock_row(
    connection: &mut PgConnection,
    segment: Uuid,
) -> Result<bool, AuditArchiveError> {
    let writing: Option<bool> = sqlx::query_scalar(
        "SELECT status = 'writing' AND deadline > clock_timestamp() \
         FROM baukit_audit_archive_segments WHERE id = $1 FOR UPDATE",
    )
    .bind(segment)
    .fetch_optional(connection)
    .await?;
    Ok(writing == Some(true))
}

/// Whether the chain still begins where the segment does.
///
/// An ending in one of the chains of a tenant can belong to a consent in the other one. So a run that moves
/// consents or endings also writes the head of the other chain, which it creates when it is missing. An append
/// there waits, and it sees the archived consents afterwards. One in a `REPEATABLE READ` transaction from before
/// the run cannot see them, and PostgreSQL refuses it with SQLSTATE `40001`.
async fn lock_heads(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<bool, AuditArchiveError> {
    let moves_consents = !consent_subjects(segment).is_empty();
    match key.chain {
        AuditChain::Main if moves_consents => {
            write_head(connection, &AuditChain::Consent.key(&key.tenant)).await?;
            starts_here(connection, key, segment).await
        }
        AuditChain::Consent if moves_consents => {
            let starts_here = starts_here(connection, key, segment).await?;
            write_head(connection, &AuditChain::Main.key(&key.tenant)).await?;
            Ok(starts_here)
        }
        AuditChain::Main | AuditChain::Consent | AuditChain::Billing => {
            starts_here(connection, key, segment).await
        }
    }
}

/// Writes the head of a chain without a change, so an append from an older snapshot fails.
async fn write_head(connection: &mut PgConnection, chain: &str) -> Result<(), AuditArchiveError> {
    sqlx::query(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         VALUES ($1, 0, $2, 1, $2) \
         ON CONFLICT (tenant_id) DO UPDATE SET seq = baukit_audit_heads.seq",
    )
    .bind(chain)
    .bind(GENESIS.as_slice())
    .execute(connection)
    .await?;
    Ok(())
}

async fn starts_here(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<bool, AuditArchiveError> {
    let row = sqlx::query(
        "SELECT seq, hash, anchor_seq, anchor_prev_hash FROM baukit_audit_heads \
         WHERE tenant_id = $1 FOR UPDATE",
    )
    .bind(key.text())
    .fetch_optional(connection)
    .await?;
    let Some(row) = row else { return Ok(false) };
    let head = head_from_row(&row)?;
    let bounds = segment.bounds();
    Ok((head.anchor_seq, head.anchor_prev_hash) == (bounds.anchor_seq, bounds.anchor_prev_hash))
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
    record_objects(connection, segment.id(), objects, |part| ObjectFacts {
        last_at: time(last_at(segment, part)),
        consents: consents(segment, part),
    })
    .await?;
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

/// What the row of an object keeps for the cleanup.
#[derive(Debug, Default)]
pub(super) struct ObjectFacts {
    pub(super) last_at: Option<SqlxTimestamp>,
    pub(super) consents: Option<i64>,
}

pub(super) async fn record_objects(
    connection: &mut PgConnection,
    segment: Uuid,
    objects: &[SegmentObject],
    facts: impl Fn(SegmentPart) -> ObjectFacts,
) -> Result<(), AuditArchiveError> {
    for object in objects {
        let ObjectFacts { last_at, consents } = facts(object.part);
        sqlx::query(
            "INSERT INTO baukit_audit_archive_objects \
               (segment, part, length, sha256, last_at, consents) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(segment)
        .bind(object.part.as_str())
        .bind(to_i64(object.digest.length)?)
        .bind(object.digest.sha256.as_slice())
        .bind(last_at)
        .bind(consents)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// When the last entry of a payload object was written. A consent has no such time, because a later entry
/// ends it.
fn last_at(segment: &ChainSegment, part: SegmentPart) -> Option<jiff::Timestamp> {
    let SegmentPart::Payloads(class) = part else {
        return None;
    };
    segment
        .entries()
        .iter()
        .filter(|entry| entry.payload.is_some() && entry.payload_class() == class)
        .filter(|entry| entry.event_type != CONSENT_CHANGED)
        .map(|entry| entry.occurred_at)
        .max()
}

/// How many consents a payload object of consents holds.
fn consents(segment: &ChainSegment, part: SegmentPart) -> Option<i64> {
    (part == SegmentPart::Payloads(DataClass::Consent)).then(|| {
        let consents = segment
            .entries()
            .iter()
            .filter(|entry| entry.payload.is_some() && entry.event_type == CONSENT_CHANGED);
        i64::try_from(consents.count()).unwrap_or(i64::MAX)
    })
}

/// The subjects whose consents the batch can hold or end.
pub(super) fn consent_subjects(segment: &ChainSegment) -> Vec<Uuid> {
    let subjects: BTreeSet<Uuid> = segment
        .entries()
        .iter()
        .filter(|entry| {
            entry.event_type == SUBJECT_ERASED
                || (entry.event_type == CONSENT_CHANGED && entry.payload.is_some())
        })
        .filter_map(|entry| Some(entry.subject?.as_uuid()))
        .collect();
    subjects.into_iter().collect()
}

async fn record_consents(
    connection: &mut PgConnection,
    key: &ChainKey,
    segment: &ChainSegment,
) -> Result<(), AuditArchiveError> {
    let subjects = consent_subjects(segment);
    if subjects.is_empty() {
        return Ok(());
    }
    let chain = key.text();
    let (first, last) = seq_range(segment)?;
    sqlx::query(RECORD_CONSENTS)
        .bind(&chain)
        .bind(first)
        .bind(last)
        .execute(&mut *connection)
        .await?;
    sqlx::query(END_CONSENTS)
        .bind(AuditChain::Main.key(&key.tenant))
        .bind(AuditChain::Consent.key(&key.tenant))
        .bind(&chain)
        .bind(first)
        .bind(last)
        .bind(subjects)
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

pub(super) fn seq_range(segment: &ChainSegment) -> Result<(i64, i64), AuditError> {
    let bounds = segment.bounds();
    Ok((to_i64(bounds.anchor_seq)?, to_i64(bounds.seq)?))
}

#[cfg(test)]
#[path = "consent_end_tests.rs"]
mod consent_end_tests;

#[cfg(test)]
#[path = "consent_ending_tests.rs"]
mod consent_ending_tests;
