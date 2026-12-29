use baukit_core::{clock::Clock, error_text::error_without_values};
use baukit_telemetry::tracing;
use jiff_sqlx::Timestamp as SqlxTimestamp;

use super::{
    AuditArchiveError, SegmentKind, SegmentPart,
    budget::Budget,
    limits::VERIFY_ACTIVITY_TIME,
    partial::StoreFailures,
    postgres_activity_verify::UncheckedBlocks,
    verify::{ArchiveVerification, is_lost},
};
use crate::ArchiveStore;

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

#[cfg(test)]
#[path = "activity_verify_tests.rs"]
mod tests;
