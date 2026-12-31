use baukit_core::{clock::Clock, error_text::error_without_values};
use baukit_telemetry::tracing;
use baukit_trace::protocol_event;
use jiff_sqlx::ToSqlx as _;
use uuid::Uuid;

use super::{
    ArchiveStores, AuditArchiveError, SegmentKind, SegmentPart,
    budget::Budget,
    limits::{ACTIVITY, CHAIN, REMOVAL_TIME},
    ownership::Ownership,
    postgres_cleanup::{CleanupTables, Removal},
    postgres_ownership::OwnerTable,
    trace,
};
use crate::{ArchiveStore, DataClass, RetentionPolicy};

/// What one call of [`AuditArchive::remove_expired`](crate::AuditArchive::remove_expired) did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemovedFromArchive {
    /// Payload objects of one class in a segment that keeps its other objects.
    pub payloads: u64,
    /// Segments whose objects and row are gone. Those of crashed runs count too.
    pub segments: u64,
    /// Segments with a copy in a store that is not configured. They stay as they are.
    pub out_of_reach: u64,
    /// Payload objects and segments that stay because a store refused to delete a copy. The next call tries
    /// again.
    pub refused: u64,
    /// Payload objects with a consent whose row is gone. Nobody can tell whether it is still active, so they
    /// stay.
    pub unknown_consents: u64,
    /// The time of the call was over before every expired object had its turn.
    pub unfinished: bool,
}

/// Every step finds its work in the tables, so a cleanup that stopped goes on where it was.
pub(super) struct Cleanup<'a, S, C> {
    pub(super) tables: CleanupTables,
    pub(super) stores: &'a ArchiveStores<S>,
    pub(super) policy: RetentionPolicy,
    pub(super) clock: &'a C,
}

/// What a step deleted, and what stays for now.
#[derive(Debug, Default)]
pub(super) struct Deleted {
    done: u64,
    refused: u64,
    unfinished: bool,
}

impl<S: ArchiveStore, C: Clock> Cleanup<'_, S, C> {
    pub(super) async fn run(&self) -> Result<RemovedFromArchive, AuditArchiveError> {
        if self.tables.give_up_overdue().await? > 0 {
            trace::segment_given_up();
        }
        let out_of_reach = self.tables.out_of_reach(&self.stores.ids()).await?;
        if out_of_reach > 0 {
            tracing::warn!(
                message =
                    "the archive keeps segments with a copy in a store that is not configured",
                segments = out_of_reach
            );
        }
        let payloads = self.delete_payloads().await?;
        self.end_segments().await?;
        let segments = self.delete_segments().await?;
        let refused = payloads.refused.saturating_add(segments.refused);
        if refused > 0 {
            tracing::error!(
                message = "an archive store did not delete expired objects",
                refused
            );
        }
        let unknown_consents = self.tables.unknown_consents().await?;
        if unknown_consents > 0 {
            tracing::error!(
                message = "the archive keeps payloads because the row of a consent in them is gone",
                objects = unknown_consents
            );
        }
        Ok(RemovedFromArchive {
            payloads: payloads.done,
            segments: self.tables.forget_emptied().await?,
            out_of_reach: out_of_reach.unsigned_abs(),
            refused,
            unknown_consents: unknown_consents.unsigned_abs(),
            unfinished: payloads.unfinished || segments.unfinished,
        })
    }

    async fn claim(&self) -> Result<(), AuditArchiveError> {
        Ownership::new(OwnerTable::new(self.tables.pool().clone()), self.stores)
            .claim()
            .await
    }

    pub(super) async fn oldest_held_age(&self) -> Result<f64, AuditArchiveError> {
        let now = self.tables.now().await?;
        let cutoffs = DataClass::ALL.map(|class| (class, self.policy.cutoff(class, now).to_sqlx()));
        self.tables
            .oldest_held_age(&cutoffs, &self.stores.ids())
            .await
    }

    /// Marks each object before a store loses the first copy, so the verification does not miss it. The objects
    /// of every class that expired get their first try before the ones that an earlier call left.
    pub(super) async fn delete_payloads(&self) -> Result<Deleted, AuditArchiveError> {
        let budget = Budget::new(self.clock, REMOVAL_TIME);
        let now = self.tables.now().await?;
        let mut deleted = Deleted::default();
        let mut refused = Vec::new();
        for class in DataClass::ALL {
            let cutoff = self.policy.cutoff(class, now).to_sqlx();
            loop {
                let expired = self
                    .tables
                    .mark_expired_payloads(class, cutoff, &self.stores.ids())
                    .await?;
                if expired.is_empty() {
                    break;
                }
                let expired = expired.into_iter().map(|removal| (removal, class));
                let batch: Vec<_> = expired.collect();
                self.delete_batch(&batch, &budget, &mut deleted, &mut refused)
                    .await?;
                if deleted.unfinished {
                    return Ok(deleted);
                }
            }
        }
        loop {
            let left = self
                .tables
                .marked_payloads(&self.stores.ids(), &refused)
                .await?;
            if left.is_empty() {
                break;
            }
            self.delete_batch(&left, &budget, &mut deleted, &mut refused)
                .await?;
            if deleted.unfinished {
                return Ok(deleted);
            }
        }
        let consents = self.policy.cutoff(DataClass::Consent, now).to_sqlx();
        self.tables.forget_consents(consents).await?;
        Ok(deleted)
    }

    async fn delete_batch(
        &self,
        batch: &[(Removal, DataClass)],
        budget: &Budget<'_, C>,
        deleted: &mut Deleted,
        refused: &mut Vec<(Uuid, DataClass)>,
    ) -> Result<(), AuditArchiveError> {
        self.claim().await?;
        for (removal, class) in batch {
            if budget.is_over() {
                deleted.unfinished = true;
                break;
            }
            if self.delete_payload(removal, *class).await? {
                deleted.done = deleted.done.saturating_add(1);
            } else {
                deleted.refused = deleted.refused.saturating_add(1);
                refused.push((removal.segment, *class));
            }
        }
        Ok(())
    }

    async fn delete_payload(
        &self,
        removal: &Removal,
        class: DataClass,
    ) -> Result<bool, AuditArchiveError> {
        let part = SegmentPart::Payloads(class);
        protocol_event!("AuditArchive", stream(removal.kind), "MarkPayload");
        if !self.delete(removal, part).await? {
            return Ok(false);
        }
        self.tables.forget_object(removal.segment, part).await?;
        protocol_event!("AuditArchive", stream(removal.kind), "DeletePayload");
        Ok(true)
    }

    /// Whether every copy of the object is gone.
    async fn delete(
        &self,
        removal: &Removal,
        part: SegmentPart,
    ) -> Result<bool, AuditArchiveError> {
        let Removal {
            segment,
            kind,
            stores,
        } = removal;
        match self.stores.delete(*kind, *segment, part, stores).await {
            Ok(()) => Ok(true),
            Err(AuditArchiveError::Archive(error)) => {
                tracing::warn!(
                    message = "an archive store refused a delete",
                    error = error_without_values(&error)
                );
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) async fn end_segments(&self) -> Result<(), AuditArchiveError> {
        let ids = self.stores.ids();
        self.tables.end_activity(&ids).await?;
        loop {
            let mut ended = false;
            for front in self.tables.finished_fronts(&ids).await? {
                if self.tables.end_front(front).await? {
                    ended = true;
                    protocol_event!("AuditArchive", CHAIN, "EndSegment");
                }
            }
            if !ended {
                return Ok(());
            }
        }
    }

    /// Deletes the objects. The caller then deletes the rows, or nobody would know the names of the objects.
    pub(super) async fn delete_segments(&self) -> Result<Deleted, AuditArchiveError> {
        let budget = Budget::new(self.clock, REMOVAL_TIME);
        let mut deleted = Deleted::default();
        let mut refused = Vec::new();
        loop {
            let segments = self.tables.to_empty(&self.stores.ids(), &refused).await?;
            if segments.is_empty() {
                return Ok(deleted);
            }
            self.claim().await?;
            for removal in &segments {
                if budget.is_over() {
                    deleted.unfinished = true;
                    return Ok(deleted);
                }
                if self.delete_objects(removal).await? {
                    deleted.done = deleted.done.saturating_add(1);
                } else {
                    deleted.refused = deleted.refused.saturating_add(1);
                    refused.push(removal.segment);
                }
            }
        }
    }

    async fn delete_objects(&self, removal: &Removal) -> Result<bool, AuditArchiveError> {
        for part in removal.kind.parts() {
            if !self.delete(removal, part).await? {
                return Ok(false);
            }
        }
        self.tables.mark_emptied(removal.segment).await?;
        protocol_event!("AuditArchive", stream(removal.kind), "DeleteObjects");
        trace::segment_deleted();
        Ok(true)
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
