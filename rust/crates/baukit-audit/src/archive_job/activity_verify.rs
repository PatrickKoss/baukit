use baukit_core::{clock::Clock, error_text::error_without_values};
use baukit_telemetry::tracing;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use sqlx::Row as _;
use uuid::Uuid;

use super::{
    AuditArchiveError, SegmentKind, SegmentPart,
    budget::Budget,
    limits::{VERIFY_ACTIVITY_DAYS, VERIFY_ACTIVITY_TIME},
    partial::StoreFailures,
    postgres_verify::{VerifyTables, hash, number},
    verify::{ArchiveVerification, is_lost},
};
use crate::{ArchiveDigest, ArchiveStore};

/// The object of a segment of the activity log that waits for its check.
#[derive(Debug)]
pub(super) struct UncheckedBlocks {
    segment: Uuid,
    stores: Vec<String>,
    digest: ArchiveDigest,
}

impl<S: ArchiveStore, C: Clock> ArchiveVerification<'_, S, C> {
    /// Reads the segments of the activity log back whose check is old, and returns the first failure of a
    /// store. The rest waits for the next call.
    pub(super) async fn check_activity(
        &self,
        start: SqlxTimestamp,
    ) -> Result<Option<AuditArchiveError>, AuditArchiveError> {
        let budget = Budget::new(self.clock, VERIFY_ACTIVITY_TIME);
        let ids = self.stores.ids();
        let mut error = None;
        let mut failures = StoreFailures::default();
        let mut unread = Vec::new();
        while !budget.is_over() {
            let Some(blocks) = self.tables.unchecked_blocks(start, &ids, &unread).await? else {
                break;
            };
            match self.reads_back(&blocks).await {
                Ok(intact) => {
                    failures.passed();
                    self.tables
                        .finish_blocks(blocks.segment, start, intact)
                        .await?;
                }
                Err(failed) => {
                    tracing::warn!(
                        message = "activity archive verification failed",
                        error = error_without_values(&failed)
                    );
                    self.tables.fail_blocks(blocks.segment).await?;
                    unread.push(blocks.segment);
                    let give_up = failures.add(&failed);
                    error.get_or_insert(failed);
                    if give_up {
                        break;
                    }
                }
            }
        }
        Ok(error)
    }

    async fn reads_back(&self, blocks: &UncheckedBlocks) -> Result<bool, AuditArchiveError> {
        let UncheckedBlocks {
            segment,
            stores,
            digest,
        } = blocks;
        let (kind, part) = (SegmentKind::Activity, SegmentPart::Blocks);
        match self
            .stores
            .read_copies(kind, *segment, part, digest, stores)
            .await
        {
            Ok(_) => Ok(true),
            Err(error) if is_lost(&error) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

impl VerifyTables {
    /// The next segment without a check in the last 30 days, or with a broken object that no check since
    /// `start` has read.
    async fn unchecked_blocks(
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
    async fn finish_blocks(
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

    async fn fail_blocks(&self, segment: Uuid) -> Result<(), AuditArchiveError> {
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

#[cfg(test)]
#[path = "activity_verify_tests.rs"]
mod tests;
