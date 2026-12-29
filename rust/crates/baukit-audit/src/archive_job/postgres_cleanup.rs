//! Every statement that removes what the archive holds.

use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    AuditArchiveError, SegmentKind, SegmentPart,
    limits::{GRACE, REMOVALS},
};
use crate::{ACTIVITY_RETENTION, AuditError, DataClass};

/// A segment whose objects the cleanup deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Removal {
    pub(super) segment: Uuid,
    pub(super) kind: SegmentKind,
    /// The ids of the stores with its copies.
    pub(super) stores: Vec<String>,
}

type RemovalRow = (Uuid, String, Vec<String>);

/// The rows of the archive, for the cleanup. It touches a segment only when no `put` of its run can arrive any
/// more, by the clock of the database.
#[derive(Clone, Debug)]
pub(super) struct CleanupTables {
    pool: PgPool,
}

impl CleanupTables {
    pub(super) const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(super) async fn now(&self) -> Result<jiff::Timestamp, AuditArchiveError> {
        let now: SqlxTimestamp = sqlx::query_scalar("SELECT now()")
            .fetch_one(&self.pool)
            .await?;
        Ok(now.to_jiff())
    }

    /// Gives up the runs whose time is over, also when no entry waits for the archive.
    pub(super) async fn give_up_overdue(&self) -> Result<u64, AuditArchiveError> {
        Ok(sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'abandoned' \
             WHERE status = 'writing' AND deadline <= now()",
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// How many segments have a copy in a store that is not among `stores`.
    pub(super) async fn out_of_reach(&self, stores: &[String]) -> Result<i64, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM baukit_audit_archive_segments WHERE NOT stores <@ $1",
        )
        .bind(stores)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Marks objects whose payloads of `class` have all expired, and returns their segments. A consent counts
    /// from its end, so the object of an active one is never among them.
    pub(super) async fn mark_expired_payloads(
        &self,
        class: DataClass,
        cutoff: SqlxTimestamp,
        stores: &[String],
    ) -> Result<Vec<Removal>, AuditArchiveError> {
        let rows: Vec<RemovalRow> = sqlx::query_as(
            "WITH expired AS ( \
               SELECT segment.id, segment.kind, segment.stores \
               FROM baukit_audit_archive_objects AS object \
               JOIN baukit_audit_archive_segments AS segment ON segment.id = object.segment \
               WHERE object.part = $1 AND segment.status = 'stored' AND segment.stores <@ $3 \
                 AND segment.deadline <= now() - make_interval(secs => $4) \
                 AND NOT object.removing \
                 AND CASE WHEN object.last_at IS NULL THEN $1 = 'consent' ELSE object.last_at < $2 END \
                 AND ($1 <> 'consent' OR NOT EXISTS ( \
                   SELECT FROM baukit_audit_archived_consents AS consent \
                   WHERE consent.tenant_id = segment.tenant_id \
                     AND consent.seq BETWEEN segment.first_seq AND segment.last_seq \
                     AND consent.event_type = 'consent_changed' \
                     AND (consent.ended_at IS NULL OR consent.ended_at >= $2))) \
               LIMIT $5) \
             UPDATE baukit_audit_archive_objects AS object SET removing = true \
             FROM expired WHERE object.segment = expired.id AND object.part = $1 \
             RETURNING expired.id, expired.kind, expired.stores",
        )
        .bind(class.as_str())
        .bind(cutoff)
        .bind(stores)
        .bind(GRACE.as_secs_f64())
        .bind(REMOVALS)
        .fetch_all(&self.pool)
        .await?;
        removals(rows)
    }

    /// Marked objects whose row is still there, without the `refused` ones. The order is random,
    /// so the ones that a store always refuses cannot take every turn.
    pub(super) async fn marked_payloads(
        &self,
        stores: &[String],
        refused: &[(Uuid, DataClass)],
    ) -> Result<Vec<(Removal, DataClass)>, AuditArchiveError> {
        let (segments, parts): (Vec<Uuid>, Vec<&str>) = refused
            .iter()
            .map(|(segment, class)| (*segment, class.as_str()))
            .unzip();
        let rows: Vec<(Uuid, String, Vec<String>, String)> = sqlx::query_as(
            "SELECT segment.id, segment.kind, segment.stores, object.part \
             FROM baukit_audit_archive_objects AS object \
             JOIN baukit_audit_archive_segments AS segment ON segment.id = object.segment \
             WHERE object.removing AND segment.status = 'stored' AND segment.stores <@ $1 \
               AND (segment.id, object.part) NOT IN (SELECT * FROM unnest($2::uuid[], $3::text[])) \
             ORDER BY random() LIMIT $4",
        )
        .bind(stores)
        .bind(segments)
        .bind(parts)
        .bind(REMOVALS)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(segment, kind, stores, part)| {
                let class = DataClass::ALL
                    .into_iter()
                    .find(|class| class.as_str() == part)
                    .ok_or(AuditError::Corrupt("a marked object of an unknown part"))?;
                Ok((removal((segment, kind, stores))?, class))
            })
            .collect()
    }

    /// Call it after every copy of the object is deleted.
    pub(super) async fn forget_object(
        &self,
        segment: Uuid,
        part: SegmentPart,
    ) -> Result<(), AuditArchiveError> {
        sqlx::query("DELETE FROM baukit_audit_archive_objects WHERE segment = $1 AND part = $2")
            .bind(segment)
            .bind(part.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes the archived consents and erasures whose period after the end is over. One stays while its
    /// payload is in the archive, or while a consent of the same subject is an entry row that it may end.
    pub(super) async fn forget_consents(
        &self,
        cutoff: SqlxTimestamp,
    ) -> Result<u64, AuditArchiveError> {
        Ok(sqlx::query(
            "DELETE FROM baukit_audit_archived_consents AS consent \
             USING baukit_audit_archive_chains AS chain \
             WHERE chain.tenant_id = consent.tenant_id \
               AND CASE consent.event_type WHEN 'consent_changed' THEN consent.ended_at \
                 ELSE consent.occurred_at END < $1 \
               AND NOT EXISTS ( \
                 SELECT FROM baukit_audit_archive_segments AS segment \
                 JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id \
                 WHERE consent.event_type = 'consent_changed' AND object.part = 'consent' \
                   AND segment.tenant_id = consent.tenant_id AND segment.status = 'stored' \
                   AND consent.seq BETWEEN segment.first_seq AND segment.last_seq) \
               AND NOT EXISTS ( \
                 SELECT FROM baukit_audit_entries AS entry \
                 WHERE entry.tenant_id IN ( \
                     CASE chain.kind WHEN 'consent' THEN left(chain.tenant_id, -length('#consent')) \
                       ELSE chain.tenant_id END, \
                     CASE chain.kind WHEN 'consent' THEN chain.tenant_id \
                       ELSE chain.tenant_id || '#consent' END) \
                   AND entry.subject = consent.subject \
                   AND entry.event_type = 'consent_changed' AND entry.payload IS NOT NULL)",
        )
        .bind(cutoff)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// The segments that hold nothing but headers, and only the first one of each chain.
    pub(super) async fn finished_fronts(
        &self,
        stores: &[String],
    ) -> Result<Vec<Uuid>, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT segment.id \
             FROM baukit_audit_archive_segments AS segment \
             JOIN baukit_audit_archive_chains AS chain \
               ON chain.tenant_id = segment.tenant_id AND chain.first_seq = segment.first_seq \
             WHERE segment.status = 'stored' AND segment.stores <@ $1 \
               AND segment.deadline <= now() - make_interval(secs => $2) \
               AND NOT EXISTS (SELECT FROM baukit_audit_archive_objects AS object \
                 WHERE object.segment = segment.id AND object.part <> 'headers') \
             LIMIT $3",
        )
        .bind(stores)
        .bind(GRACE.as_secs_f64())
        .bind(REMOVALS)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Lets the archive of the chain begin behind the segment, in one transaction. Returns `false` when
    /// another cleanup did it first.
    pub(super) async fn end_front(&self, segment: Uuid) -> Result<bool, AuditArchiveError> {
        let mut transaction = self.pool.begin().await?;
        let moved = sqlx::query(
            "UPDATE baukit_audit_archive_chains AS chain \
             SET first_seq = segment.last_seq + 1, first_prev_hash = segment.last_hash \
             FROM baukit_audit_archive_segments AS segment \
             WHERE segment.id = $1 AND segment.status = 'stored' \
               AND chain.tenant_id = segment.tenant_id AND chain.first_seq = segment.first_seq",
        )
        .bind(segment)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let ended = sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'expiring' \
             WHERE id = $1 AND status = 'stored'",
        )
        .bind(segment)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if (moved, ended) != (1, 1) {
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }

    /// Ends the segments of the activity log whose last entry has expired.
    pub(super) async fn end_activity(&self, stores: &[String]) -> Result<u64, AuditArchiveError> {
        Ok(sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'expiring' \
             WHERE kind = 'activity' AND status = 'stored' AND stores <@ $1 \
               AND last_at < now() - make_interval(secs => $2) \
               AND deadline <= now() - make_interval(secs => $3)",
        )
        .bind(stores)
        .bind(ACTIVITY_RETENTION.as_secs_f64())
        .bind(GRACE.as_secs_f64())
        .execute(&self.pool)
        .await?
        .rows_affected())
    }

    /// Given up and expired segments that may still have objects, without the `refused` ones. The order is
    /// random, so the ones that a store always refuses cannot take every turn.
    pub(super) async fn to_empty(
        &self,
        stores: &[String],
        refused: &[Uuid],
    ) -> Result<Vec<Removal>, AuditArchiveError> {
        let rows: Vec<RemovalRow> = sqlx::query_as(
            "SELECT id, kind, stores FROM baukit_audit_archive_segments \
             WHERE status IN ('abandoned', 'expiring') AND stores <@ $1 AND id <> ALL($4) \
               AND deadline <= now() - make_interval(secs => $2) \
             ORDER BY random() LIMIT $3",
        )
        .bind(stores)
        .bind(GRACE.as_secs_f64())
        .bind(REMOVALS)
        .bind(refused)
        .fetch_all(&self.pool)
        .await?;
        removals(rows)
    }

    /// Call it after every object that the segment can have is deleted.
    pub(super) async fn mark_emptied(&self, segment: Uuid) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_segments SET status = 'emptied' \
             WHERE id = $1 AND status IN ('abandoned', 'expiring')",
        )
        .bind(segment)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes the rows of the segments without objects.
    pub(super) async fn forget_emptied(&self) -> Result<u64, AuditArchiveError> {
        Ok(
            sqlx::query("DELETE FROM baukit_audit_archive_segments WHERE status = 'emptied'")
                .execute(&self.pool)
                .await?
                .rows_affected(),
        )
    }
}

fn removals(rows: Vec<RemovalRow>) -> Result<Vec<Removal>, AuditArchiveError> {
    rows.into_iter().map(removal).collect()
}

fn removal((segment, kind, stores): RemovalRow) -> Result<Removal, AuditArchiveError> {
    let kind =
        SegmentKind::parse(&kind).ok_or(AuditError::Corrupt("a segment of an unknown kind"))?;
    Ok(Removal {
        segment,
        kind,
        stores,
    })
}
