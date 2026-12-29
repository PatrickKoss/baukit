use std::{collections::BTreeMap, time::Instant};

use baukit_core::{clock::Clock, error_text::error_without_values};
use baukit_credential_vault::managed::KeyRingStore;
use baukit_telemetry::tracing;
use baukit_trace::protocol_event;
use jiff_sqlx::Timestamp as SqlxTimestamp;
use uuid::Uuid;

use super::{
    ActivitySegment, ArchiveStores, AuditArchiveError,
    limits::{ACTIVITY, RUN_TIME},
    ownership::Ownership,
    postgres::Committed,
    postgres_activity::{ActivityTables, Feeds, ReadFeeds, SealedFeeds},
    postgres_feed_keys::{FeedKeys, OpenedKeys},
    postgres_ownership::OwnerTable,
};
use crate::ArchiveStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FeedsOutcome {
    /// So many entries left PostgreSQL.
    Stored(u64),
    /// Another run works on the activity log or crashed less than its deadline ago.
    Busy,
    /// No entry that can be read is left in these days.
    Nothing,
    /// An erasure, the purge or a repeated action changed the rows after the run read them.
    Changed,
}

/// A run with a committed row. Each step may be the last one before a crash.
pub(super) struct ActivityRun<'a, S, K, C> {
    pub(super) tables: &'a ActivityTables,
    pub(super) stores: &'a ArchiveStores<S>,
    pub(super) keys: &'a FeedKeys<K>,
    pub(super) clock: &'a C,
    id: Uuid,
    deadline: Instant,
}

impl<'a, S: ArchiveStore, K: KeyRingStore + 'static, C: Clock> ActivityRun<'a, S, K, C> {
    /// Commits the row of a new run, or returns `None` while another run may still write.
    pub(super) async fn begin(
        tables: &'a ActivityTables,
        stores: &'a ArchiveStores<S>,
        keys: &'a FeedKeys<K>,
        clock: &'a C,
    ) -> Result<Option<Self>, AuditArchiveError> {
        let run = Self {
            tables,
            stores,
            keys,
            clock,
            id: Uuid::new_v4(),
            deadline: clock
                .instant()
                .checked_add(RUN_TIME)
                .ok_or(AuditArchiveError::Overdue)?,
        };
        let begun = tables.begin(run.id, &stores.ids()).await?;
        if !begun {
            return Ok(None);
        }
        protocol_event!("AuditArchive", ACTIVITY, "Begin");
        Ok(Some(run))
    }

    /// Archives up to `rows` entries of the days that begin at `start`. A feed with a row that this version
    /// cannot read, or with a key that does not open, goes to `held` and stays. A feed in `held` is not read.
    pub(super) async fn finish(
        self,
        start: SqlxTimestamp,
        rows: i64,
        held: &mut Vec<Uuid>,
    ) -> Result<FeedsOutcome, AuditArchiveError> {
        let result = self.move_batch(start, rows, held).await;
        if matches!(result, Ok(FeedsOutcome::Stored(_))) {
            return result;
        }
        let given_up = self.give_up().await;
        if given_up.is_err() {
            tracing::warn!(message = "an archive run keeps its row until its deadline");
        }
        let outcome = result?;
        given_up?;
        Ok(outcome)
    }

    pub(super) async fn give_up(&self) -> Result<(), AuditArchiveError> {
        self.tables.give_up(self.id).await?;
        protocol_event!("AuditArchive", ACTIVITY, "GiveUp");
        Ok(())
    }

    async fn move_batch(
        &self,
        start: SqlxTimestamp,
        rows: i64,
        held: &mut Vec<Uuid>,
    ) -> Result<FeedsOutcome, AuditArchiveError> {
        let ReadFeeds {
            mut feeds,
            unreadable,
        } = self.tables.read(start, rows, held).await?;
        hold(unreadable, held);
        if feeds.is_empty() {
            return Ok(FeedsOutcome::Nothing);
        }
        let Some(sealed) = self.seal(&mut feeds, held).await? else {
            return Ok(if feeds.is_empty() {
                FeedsOutcome::Nothing
            } else {
                FeedsOutcome::Changed
            });
        };
        self.write(&sealed).await?;
        self.commit(&sealed, &feeds).await
    }

    /// Seals each feed with its stored key. A feed whose key does not open moves from `feeds` to `held`.
    /// `None` when no feed is left or an erasure deleted all of them.
    pub(super) async fn seal(
        &self,
        feeds: &mut Feeds,
        held: &mut Vec<Uuid>,
    ) -> Result<Option<SealedFeeds>, AuditArchiveError> {
        let ids: Vec<Uuid> = feeds.keys().copied().collect();
        let OpenedKeys { keys, unopened } = self.keys.load_or_create(&ids).await?;
        feeds.retain(|feed, _| !unopened.contains_key(feed));
        hold(unopened, held);
        if keys.is_empty() {
            return Ok(None);
        }
        let mut segment = ActivitySegment::new(self.id);
        for (feed, key) in &keys {
            if let Some(entries) = feeds.get(feed) {
                segment.add_feed(*feed, key, entries)?;
            }
        }
        let (object, blocks) = segment.finish()?;
        Ok(Some(SealedFeeds { object, blocks }))
    }

    /// Returns when every copy of the object was read back.
    pub(super) async fn write(&self, sealed: &SealedFeeds) -> Result<(), AuditArchiveError> {
        let objects = std::slice::from_ref(&sealed.object);
        self.stores.write(objects, self.clock, self.deadline).await
    }

    /// Claims the stores, then records the segment and deletes exactly its entries in one transaction.
    pub(super) async fn commit(
        &self,
        sealed: &SealedFeeds,
        feeds: &Feeds,
    ) -> Result<FeedsOutcome, AuditArchiveError> {
        Ownership::new(OwnerTable::new(self.tables.pool().clone()), self.stores)
            .claim()
            .await?;
        if self.clock.instant() >= self.deadline {
            return Err(AuditArchiveError::Overdue);
        }
        let committed = self.tables.commit(self.id, sealed, feeds).await?;
        protocol_event!("AuditArchive", ACTIVITY, "Commit", { stored: matches!(committed, Committed::Stored(_)) });
        match committed {
            Committed::Stored(entries) => Ok(FeedsOutcome::Stored(entries)),
            Committed::Changed => Ok(FeedsOutcome::Changed),
            Committed::Lost => Err(AuditArchiveError::Overdue),
        }
    }
}

/// Keeps the feeds that an error concerns out of the later runs of the call.
fn hold(failed: BTreeMap<Uuid, AuditArchiveError>, held: &mut Vec<Uuid>) {
    for (feed, error) in failed {
        tracing::error!(
            message = "a feed of the activity log could not be archived",
            error = error_without_values(&error)
        );
        held.push(feed);
    }
}

#[cfg(test)]
#[path = "activity_run_tests.rs"]
mod tests;
