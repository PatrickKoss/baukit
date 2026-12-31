use std::time::Instant;

use baukit_core::clock::Clock;
use baukit_telemetry::tracing;
use baukit_trace::protocol_event;
use uuid::Uuid;

use super::{
    ArchiveStores, AuditArchiveError, ChainSegment, SegmentKind, SegmentObject,
    limits::{CHAIN, RUN_TIME},
    ownership::Ownership,
    postgres::{ArchiveTables, Committed},
    postgres_ownership::OwnerTable,
    trace,
};
use crate::{ArchiveStore, AuditChain, AuditError, TenantId};

/// One chain of one tenant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChainKey {
    pub(super) tenant: TenantId,
    pub(super) chain: AuditChain,
}

impl ChainKey {
    /// Reads the key that the tables have for a chain.
    pub(super) fn parse(chain: AuditChain, text: &str) -> Result<Self, AuditError> {
        let tenant = chain
            .tenant_of(text)
            .ok_or(AuditError::Corrupt("a chain key without its suffix"))?;
        Ok(Self {
            tenant: TenantId::new(tenant)?,
            chain,
        })
    }

    pub(super) fn text(&self) -> String {
        self.chain.key(&self.tenant)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChainOutcome {
    /// So many entries left PostgreSQL.
    Stored(u64),
    /// Another run works on the chain or crashed less than its deadline ago.
    Busy,
    /// No entry is old enough.
    Nothing,
    /// Retention changed the rows after the run read them.
    Changed,
}

/// A run with a committed row. Each step may be the last one before a crash.
#[derive(Debug)]
pub(super) struct ChainRun<'a, S, C> {
    tables: &'a ArchiveTables,
    stores: &'a ArchiveStores<S>,
    clock: &'a C,
    key: &'a ChainKey,
    id: Uuid,
    deadline: Instant,
}

/// Archives the start of one chain, at most `rows` entries.
pub(super) async fn archive_batch<S: ArchiveStore, C: Clock>(
    tables: &ArchiveTables,
    stores: &ArchiveStores<S>,
    clock: &C,
    key: &ChainKey,
    rows: i64,
) -> Result<ChainOutcome, AuditArchiveError> {
    let Some(run) = ChainRun::begin(tables, stores, clock, key).await? else {
        return Ok(ChainOutcome::Busy);
    };
    let result = run.move_batch(rows).await;
    if matches!(result, Ok(ChainOutcome::Stored(_))) {
        return result;
    }
    let given_up = run.give_up().await;
    if given_up.is_err() {
        tracing::warn!(message = "an archive run keeps its row until its deadline");
    }
    let outcome = result?;
    given_up?;
    Ok(outcome)
}

impl<'a, S: ArchiveStore, C: Clock> ChainRun<'a, S, C> {
    /// Commits the row of a new run, or returns `None` while another run may still write.
    pub(super) async fn begin(
        tables: &'a ArchiveTables,
        stores: &'a ArchiveStores<S>,
        clock: &'a C,
        key: &'a ChainKey,
    ) -> Result<Option<Self>, AuditArchiveError> {
        let run = Self {
            tables,
            stores,
            clock,
            key,
            id: Uuid::new_v4(),
            deadline: clock
                .instant()
                .checked_add(RUN_TIME)
                .ok_or(AuditArchiveError::Overdue)?,
        };
        let begun = tables
            .begin(
                SegmentKind::Chain(key.chain),
                Some(&key.text()),
                run.id,
                &stores.ids(),
            )
            .await?;
        if !begun {
            return Ok(None);
        }
        protocol_event!("AuditArchive", CHAIN, "Begin");
        trace::segment_begun();
        Ok(Some(run))
    }

    async fn move_batch(&self, rows: i64) -> Result<ChainOutcome, AuditArchiveError> {
        let Some(segment) = self.read(rows).await? else {
            return Ok(ChainOutcome::Nothing);
        };
        let objects = segment.encode()?;
        self.write(&objects).await?;
        trace::objects_written();
        self.commit(&segment, &objects).await
    }

    pub(super) async fn read(&self, rows: i64) -> Result<Option<ChainSegment>, AuditArchiveError> {
        self.tables.read(self.key, self.id, rows).await
    }

    /// Returns when every copy of every object was read back.
    pub(super) async fn write(&self, objects: &[SegmentObject]) -> Result<(), AuditArchiveError> {
        self.stores.write(objects, self.clock, self.deadline).await
    }

    /// Claims the stores, then records the segment and deletes exactly its entries in one transaction.
    pub(super) async fn commit(
        &self,
        segment: &ChainSegment,
        objects: &[SegmentObject],
    ) -> Result<ChainOutcome, AuditArchiveError> {
        Ownership::new(OwnerTable::new(self.tables.pool().clone()), self.stores)
            .claim()
            .await?;
        if self.clock.instant() >= self.deadline {
            return Err(AuditArchiveError::Overdue);
        }
        let committed = self.tables.commit(self.key, segment, objects).await?;
        protocol_event!("AuditArchive", CHAIN, "Commit", { stored: matches!(committed, Committed::Stored(_)) });
        match committed {
            Committed::Stored(entries) => {
                trace::segment_committed();
                Ok(ChainOutcome::Stored(entries))
            }
            Committed::Changed => Ok(ChainOutcome::Changed),
            Committed::Lost => Err(AuditArchiveError::Overdue),
        }
    }

    pub(super) async fn give_up(&self) -> Result<(), AuditArchiveError> {
        self.tables.give_up(self.id).await?;
        protocol_event!("AuditArchive", CHAIN, "GiveUp");
        trace::segment_given_up();
        Ok(())
    }
}

#[cfg(test)]
#[path = "chain_run_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "chain_commit_tests.rs"]
mod commit_tests;
