use baukit_telemetry::tracing;
use baukit_trace::protocol_event;
use jiff_sqlx::ToSqlx as _;

use super::{
    ArchiveStores, AuditArchiveError, SegmentKind, SegmentPart,
    limits::{ACTIVITY, CHAIN, REMOVAL_ROUNDS},
    postgres_cleanup::{CleanupTables, Removal},
};
use crate::{ArchiveStore, DataClass, RetentionPolicy, retention::count};

/// What one call of [`AuditArchive::remove_expired`](crate::AuditArchive::remove_expired) did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemovedFromArchive {
    /// Payload objects of one class in a segment that keeps its other objects.
    pub payloads: u64,
    /// Segments whose objects and row are gone. Those of crashed runs count too.
    pub segments: u64,
    /// Segments with a copy in a store that is not configured any more. They stay.
    pub out_of_reach: u64,
}

/// Every step finds its work in the tables, so a cleanup that stopped goes on where it was.
pub(super) struct Cleanup<'a, S> {
    pub(super) tables: CleanupTables,
    pub(super) stores: &'a ArchiveStores<S>,
    pub(super) policy: RetentionPolicy,
}

impl<S: ArchiveStore> Cleanup<'_, S> {
    pub(super) async fn run(&self) -> Result<RemovedFromArchive, AuditArchiveError> {
        self.tables.give_up_overdue().await?;
        let out_of_reach = self.tables.out_of_reach(self.stores.copies()).await?;
        if out_of_reach > 0 {
            tracing::warn!(
                message =
                    "the archive keeps segments with a copy in a store that is not configured",
                segments = out_of_reach
            );
        }
        let payloads = self.delete_payloads().await?;
        self.end_segments().await?;
        Ok(RemovedFromArchive {
            payloads,
            segments: self.delete_segments().await?,
            out_of_reach: out_of_reach.unsigned_abs(),
        })
    }

    async fn delete_payloads(&self) -> Result<u64, AuditArchiveError> {
        let now = self.tables.now().await?;
        let mut deleted: u64 = 0;
        for class in DataClass::ALL {
            let cutoff = self.policy.cutoff(class, now).to_sqlx();
            for _ in 0..REMOVAL_ROUNDS {
                let expired = self
                    .tables
                    .expired_payloads(class, cutoff, self.stores.copies())
                    .await?;
                if expired.is_empty() {
                    break;
                }
                for removal in &expired {
                    self.delete_payload(*removal, class).await?;
                }
                deleted = deleted.saturating_add(count(expired.len()));
            }
        }
        let consents = self.policy.cutoff(DataClass::Consent, now).to_sqlx();
        self.tables.forget_consents(consents).await?;
        Ok(deleted)
    }

    async fn delete_payload(
        &self,
        removal: Removal,
        class: DataClass,
    ) -> Result<(), AuditArchiveError> {
        let part = SegmentPart::Payloads(class);
        self.stores
            .delete(removal.kind, removal.segment, part)
            .await?;
        self.tables.forget_object(removal.segment, part).await?;
        protocol_event!("AuditArchive", stream(removal.kind), "DeletePayload");
        Ok(())
    }

    async fn end_segments(&self) -> Result<(), AuditArchiveError> {
        self.tables.end_activity(self.stores.copies()).await?;
        for _ in 0..REMOVAL_ROUNDS {
            let fronts = self.tables.finished_fronts(self.stores.copies()).await?;
            if fronts.is_empty() {
                break;
            }
            for front in fronts {
                if self.tables.end_front(front).await? {
                    protocol_event!("AuditArchive", CHAIN, "EndSegment");
                }
            }
        }
        Ok(())
    }

    /// Deletes the objects, then the row, or nobody would know the names of the objects.
    async fn delete_segments(&self) -> Result<u64, AuditArchiveError> {
        for _ in 0..REMOVAL_ROUNDS {
            let segments = self.tables.to_empty(self.stores.copies()).await?;
            if segments.is_empty() {
                break;
            }
            for removal in segments {
                for part in removal.kind.parts() {
                    self.stores
                        .delete(removal.kind, removal.segment, part)
                        .await?;
                }
                self.tables.mark_emptied(removal.segment).await?;
                protocol_event!("AuditArchive", stream(removal.kind), "DeleteObjects");
            }
        }
        self.tables.forget_emptied().await
    }
}

const fn stream(kind: SegmentKind) -> &'static str {
    match kind {
        SegmentKind::Chain(_) => CHAIN,
        SegmentKind::Activity => ACTIVITY,
    }
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;

#[cfg(all(test, feature = "trace-validation"))]
mod trace_tests;
