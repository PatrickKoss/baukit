//! Every statement that reads what the archive of the chains should hold.

use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    AuditArchiveError, SegmentKind, SegmentPart, VerifiedArchives, chain_run::ChainKey,
    postgres::ArchiveTables,
};
use crate::{ArchiveDigest, AuditChain, AuditError, ChainHead, Hash};

/// How many chains a pass takes at once.
const PAGE: i64 = 500;

/// The stored segments of a chain and where they have to begin and end, from one snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ArchivedChain {
    /// The anchor of the archive, and as its last entry the one before the anchor of the entry rows.
    pub(super) bounds: ChainHead,
    pub(super) segments: Vec<StoredSegment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredSegment {
    pub(super) id: Uuid,
    /// Its first and last entry, and the hash before the first one.
    pub(super) bounds: ChainHead,
    /// The ids of the stores with its copies.
    pub(super) stores: Vec<String>,
    /// The headers come first. A payload object that the cleanup deletes is not among them.
    pub(super) objects: Vec<(SegmentPart, ArchiveDigest)>,
}

/// A chain that waits for its check.
#[derive(Debug)]
pub(super) struct UncheckedChain {
    /// The key in the tables.
    pub(super) text: String,
    pub(super) chain: AuditChain,
    /// The last entry that an unfinished check has read.
    pub(super) checked_to: Option<i64>,
}

#[derive(Clone, Debug)]
pub(super) struct VerifyTables {
    pool: PgPool,
}

impl VerifyTables {
    pub(super) fn new(tables: &ArchiveTables) -> Self {
        Self {
            pool: tables.pool().clone(),
        }
    }

    /// The start of a pass: `wanted`, or a time after every finished check without one. A clock that was set
    /// back hides no chain from the pass.
    pub(super) async fn start_of_pass(
        &self,
        wanted: Option<Timestamp>,
    ) -> Result<SqlxTimestamp, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT least($1, greatest(clock_timestamp(), max(checked_at) + interval '1 microsecond')) \
             FROM baukit_audit_archive_chains",
        )
        .bind(wanted.map(|wanted| wanted.to_sqlx()))
        .fetch_one(&self.pool)
        .await?)
    }

    /// The next chains with an archive that no check since `start` has finished, without the `unread` ones.
    /// The one with the oldest check comes first, and the ones that could not be read last time come last.
    pub(super) async fn unchecked(
        &self,
        start: SqlxTimestamp,
        unread: &[String],
    ) -> Result<Vec<UncheckedChain>, AuditArchiveError> {
        let rows: Vec<(String, String, Option<i64>)> = sqlx::query_as(
            "SELECT tenant_id, kind, checked_to FROM baukit_audit_archive_chains \
             WHERE first_seq IS NOT NULL AND (checked_at IS NULL OR checked_at < $1) \
               AND tenant_id <> ALL($2) \
             ORDER BY read_failed_at NULLS FIRST, checked_at NULLS FIRST, tenant_id LIMIT $3",
        )
        .bind(start)
        .bind(unread)
        .bind(PAGE)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(text, kind, checked_to)| {
                let chain = AuditChain::ALL
                    .into_iter()
                    .find(|chain| chain.as_str() == kind)
                    .ok_or(AuditError::Corrupt("a chain of an unknown kind"))?;
                Ok(UncheckedChain {
                    text,
                    chain,
                    checked_to,
                })
            })
            .collect()
    }

    /// Records the result of a check that read the whole archive of the chain.
    pub(super) async fn finish_check(
        &self,
        key: &ChainKey,
        start: SqlxTimestamp,
        result: &str,
    ) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_chains SET checked_at = greatest(clock_timestamp(), $2), \
             check_result = $3, checked_to = NULL, read_failed_at = NULL WHERE tenant_id = $1",
        )
        .bind(key.text())
        .bind(start)
        .bind(result)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Remembers that a store or the database failed during the check. The last result stays.
    pub(super) async fn fail_check(&self, chain: &str) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_chains SET read_failed_at = clock_timestamp() \
             WHERE tenant_id = $1",
        )
        .bind(chain)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lets the next check of the chain begin behind the entry `checked_to`.
    pub(super) async fn pause_check(
        &self,
        key: &ChainKey,
        checked_to: i64,
    ) -> Result<(), AuditArchiveError> {
        sqlx::query("UPDATE baukit_audit_archive_chains SET checked_to = $2 WHERE tenant_id = $1")
            .bind(key.text())
            .bind(checked_to)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The chains with an archive by the result of their last finished check.
    pub(super) async fn results(&self) -> Result<VerifiedArchives, AuditArchiveError> {
        type Counts = (i64, i64, i64, i64, i64, i64);
        let (intact, broken, out_of_reach, unchecked, unread, broken_activity): Counts =
            sqlx::query_as(
                "SELECT count(*) FILTER (WHERE check_result = 'intact'), \
               count(*) FILTER (WHERE check_result = 'broken'), \
               count(*) FILTER (WHERE check_result = 'out_of_reach'), \
               count(*) FILTER (WHERE check_result IS NULL), \
               count(*) FILTER (WHERE read_failed_at IS NOT NULL), \
               (SELECT count(*) FROM baukit_audit_archive_objects AS object \
                 JOIN baukit_audit_archive_segments AS segment ON segment.id = object.segment \
                 WHERE object.part = 'blocks' AND object.check_result = 'broken' \
                   AND segment.status = 'stored') \
             FROM baukit_audit_archive_chains WHERE first_seq IS NOT NULL",
            )
            .fetch_one(&self.pool)
            .await?;
        Ok(VerifiedArchives {
            intact: intact.unsigned_abs(),
            broken: broken.unsigned_abs(),
            out_of_reach: out_of_reach.unsigned_abs(),
            unchecked: unchecked.unsigned_abs(),
            unread: unread.unsigned_abs(),
            broken_activity: broken_activity.unsigned_abs(),
            unfinished: false,
        })
    }

    pub(super) const fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub(super) async fn archived(
        &self,
        key: &ChainKey,
    ) -> Result<Option<ArchivedChain>, AuditArchiveError> {
        let rows = sqlx::query(
            "SELECT chain.first_seq, chain.first_prev_hash, head.anchor_seq, head.anchor_prev_hash, \
               segment.id, segment.stores, segment.first_seq AS segment_first_seq, segment.last_seq, \
               segment.first_prev_hash AS segment_first_prev_hash, segment.last_hash, \
               object.part, object.length, object.sha256 \
             FROM baukit_audit_archive_chains AS chain \
             JOIN baukit_audit_heads AS head ON head.tenant_id = chain.tenant_id \
             LEFT JOIN baukit_audit_archive_segments AS segment \
               ON segment.tenant_id = chain.tenant_id AND segment.status = 'stored' \
             LEFT JOIN baukit_audit_archive_objects AS object \
               ON object.segment = segment.id AND NOT object.removing \
             WHERE chain.tenant_id = $1 AND chain.first_seq IS NOT NULL \
             ORDER BY segment.first_seq, segment.id, object.part <> 'headers', object.part",
        )
        .bind(key.text())
        .fetch_all(&self.pool)
        .await?;
        let Some(first) = rows.first() else {
            return Ok(None);
        };
        let bounds = ChainHead {
            seq: number(first, "anchor_seq")?.saturating_sub(1),
            hash: hash(first, "anchor_prev_hash")?,
            anchor_seq: number(first, "first_seq")?,
            anchor_prev_hash: hash(first, "first_prev_hash")?,
        };
        let mut segments: Vec<StoredSegment> = Vec::new();
        for row in &rows {
            let Some(id) = row.try_get::<Option<Uuid>, _>("id")? else {
                continue;
            };
            let object = object_from_row(row, key.chain)?;
            match segments.last_mut().filter(|segment| segment.id == id) {
                Some(segment) => segment.objects.extend(object),
                None => segments.push(StoredSegment {
                    id,
                    bounds: ChainHead {
                        seq: number(row, "last_seq")?,
                        hash: hash(row, "last_hash")?,
                        anchor_seq: number(row, "segment_first_seq")?,
                        anchor_prev_hash: hash(row, "segment_first_prev_hash")?,
                    },
                    stores: row.try_get("stores")?,
                    objects: object.into_iter().collect(),
                }),
            }
        }
        Ok(Some(ArchivedChain { bounds, segments }))
    }
}

fn object_from_row(
    row: &PgRow,
    chain: AuditChain,
) -> Result<Option<(SegmentPart, ArchiveDigest)>, AuditArchiveError> {
    let Some(name) = row.try_get::<Option<&str>, _>("part")? else {
        return Ok(None);
    };
    let part = SegmentKind::Chain(chain)
        .parts()
        .into_iter()
        .find(|part| part.as_str() == name)
        .ok_or(AuditError::Corrupt("an object of an unknown part"))?;
    let digest = ArchiveDigest {
        length: number(row, "length")?,
        sha256: hash(row, "sha256")?,
    };
    Ok(Some((part, digest)))
}

pub(super) fn number(row: &PgRow, column: &str) -> Result<u64, AuditArchiveError> {
    let value: i64 = row.try_get(column)?;
    Ok(u64::try_from(value).map_err(|_| AuditError::Corrupt("a negative number"))?)
}

pub(super) fn hash(row: &PgRow, column: &str) -> Result<Hash, AuditArchiveError> {
    let value: &[u8] = row.try_get(column)?;
    Ok(Hash::try_from(value).map_err(|_| AuditError::Corrupt("a hash of the wrong length"))?)
}
