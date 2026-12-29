//! Every statement that reads what the archive of the chains should hold.

use sqlx::{PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    AuditArchiveError, SegmentKind, SegmentPart, chain_run::ChainKey, postgres::ArchiveTables,
};
use crate::{ArchiveDigest, AuditChain, AuditError, ChainHead, Hash, TenantId};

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

    /// The next chains that have an archive, after `after` in the order of their keys.
    pub(super) async fn chains(
        &self,
        after: Option<&ChainKey>,
    ) -> Result<Vec<ChainKey>, AuditArchiveError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT tenant_id, kind FROM baukit_audit_archive_chains \
             WHERE first_seq IS NOT NULL AND ($1::text IS NULL OR tenant_id > $1) \
             ORDER BY tenant_id LIMIT $2",
        )
        .bind(after.map(ChainKey::text))
        .bind(PAGE)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(key, kind)| {
                let chain = AuditChain::ALL
                    .into_iter()
                    .find(|chain| chain.as_str() == kind)
                    .ok_or(AuditError::Corrupt("a chain of an unknown kind"))?;
                let tenant = chain
                    .tenant_of(&key)
                    .ok_or(AuditError::Corrupt("a chain key without its suffix"))?;
                Ok(ChainKey {
                    tenant: TenantId::new(tenant)?,
                    chain,
                })
            })
            .collect()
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

fn number(row: &PgRow, column: &str) -> Result<u64, AuditArchiveError> {
    let value: i64 = row.try_get(column)?;
    Ok(u64::try_from(value).map_err(|_| AuditError::Corrupt("a negative number"))?)
}

fn hash(row: &PgRow, column: &str) -> Result<Hash, AuditArchiveError> {
    let value: &[u8] = row.try_get(column)?;
    Ok(Hash::try_from(value).map_err(|_| AuditError::Corrupt("a hash of the wrong length"))?)
}
