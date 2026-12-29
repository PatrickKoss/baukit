use baukit_telemetry::tracing;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::Row as _;
use uuid::Uuid;

use super::{
    AuditArchiveError,
    limits::VERIFY_ACTIVITY_DAYS,
    postgres_verify::{VerifyTables, hash, number},
};
use crate::ArchiveDigest;

/// The object of a segment of the activity log that waits for its check.
#[derive(Debug)]
pub(super) struct UncheckedBlocks {
    pub(super) segment: Uuid,
    pub(super) stores: Vec<String>,
    pub(super) digest: ArchiveDigest,
}

impl VerifyTables {
    /// The next segment without a check in the last 30 days, or with a broken object that no check since
    /// `start` has read.
    pub(super) async fn unchecked_blocks(
        &self,
        start: SqlxTimestamp,
        stores: &[String],
        unread: &[Uuid],
    ) -> Result<Option<UncheckedBlocks>, AuditArchiveError> {
        let row = sqlx::query(
            "SELECT segment.id, segment.stores, object.length, object.sha256 \
             FROM baukit_audit_archive_objects AS object \
             JOIN baukit_audit_archive_segments AS segment ON segment.id = object.segment \
             WHERE object.part = 'blocks' AND segment.status = 'stored' AND segment.stores <@ $2 \
               AND segment.id <> ALL($3) \
               AND (object.checked_at IS NULL \
                 OR object.checked_at < now() - make_interval(days => $4) \
                 OR (object.check_result = 'broken' AND object.checked_at < $1)) \
             ORDER BY object.read_failed_at NULLS FIRST, object.checked_at NULLS FIRST, segment.id \
             LIMIT 1",
        )
        .bind(start)
        .bind(stores)
        .bind(unread)
        .bind(VERIFY_ACTIVITY_DAYS)
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(UncheckedBlocks {
            segment: row.try_get("id")?,
            stores: row.try_get("stores")?,
            digest: ArchiveDigest {
                length: number(&row, "length")?,
                sha256: hash(&row, "sha256")?,
            },
        }))
    }

    /// Records the check. The cleanup ends a segment before it deletes the object, so a missing one counts
    /// only while the segment is stored.
    pub(super) async fn finish_blocks(
        &self,
        segment: Uuid,
        start: SqlxTimestamp,
        intact: bool,
    ) -> Result<(), AuditArchiveError> {
        let recorded = sqlx::query(
            "UPDATE baukit_audit_archive_objects AS object \
             SET checked_at = greatest(clock_timestamp(), $2), check_result = $3, read_failed_at = NULL \
             FROM baukit_audit_archive_segments AS segment \
             WHERE segment.id = $1 AND segment.status = 'stored' \
               AND object.segment = segment.id AND object.part = 'blocks'",
        )
        .bind(segment)
        .bind(start)
        .bind(if intact { "intact" } else { "broken" })
        .execute(self.pool())
        .await?
        .rows_affected();
        if recorded == 1 && !intact {
            tracing::error!(message = "activity archive broken", %segment);
        }
        Ok(())
    }

    pub(super) async fn fail_blocks(&self, segment: Uuid) -> Result<(), AuditArchiveError> {
        sqlx::query(
            "UPDATE baukit_audit_archive_objects SET read_failed_at = clock_timestamp() \
             WHERE segment = $1 AND part = 'blocks'",
        )
        .bind(segment)
        .execute(self.pool())
        .await?;
        Ok(())
    }
}
