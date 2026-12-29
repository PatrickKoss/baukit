use std::collections::{BTreeMap, BTreeSet};

use baukit_core::{
    clock::{Clock, SystemClock},
    maintenance::cutoff,
};
use baukit_credential_vault::{
    RecordKey,
    managed::{KeyRingStore, ManagedKeys, PostgresKeyRingStore},
};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    ActivityBlock, ArchiveStores, ArchivedActivity, ArchivedActor, AuditArchiveError,
    activity_run::{ActivityRun, FeedsOutcome},
    limits::{BATCH_ROWS, MAX_SEGMENTS},
    open_activity_block,
    postgres_activity::ActivityTables,
    postgres_feed_keys::FeedKeys,
};
use crate::{
    ACTIVITY_RETENTION, ActivityEntry, ArchiveError, ArchiveStore, FeedOwner, RecordedActor,
};

/// Moves activity entries that are older than three months from PostgreSQL into an archive store, each feed
/// sealed with its own key.
///
/// An erasure deletes the feed and with it the key, so it needs no call to the store. Pass
/// [`ActivityFeedKeyRows`](crate::ActivityFeedKeyRows) to the rotation of the ring. [`AuditArchive`](crate::AuditArchive)
/// deletes the expired segments of both logs, so a product runs it too.
pub struct ActivityArchive<S, K = PostgresKeyRingStore, C = SystemClock> {
    tables: ActivityTables,
    stores: ArchiveStores<S>,
    keys: FeedKeys<K>,
    clock: C,
}

/// What one call of [`ActivityArchive::archive_feeds`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArchivedFeeds {
    pub segments: u64,
    pub entries: u64,
    /// Runs that ended because another one was at work or the rows changed.
    pub skipped: u64,
}

impl<S: ArchiveStore, K: KeyRingStore + 'static> ActivityArchive<S, K> {
    /// `keys` seals the key of each feed. Its ring may seal other rows too.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError::MissingMigration`] without the tables of
    /// [`POSTGRES_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ARCHIVE_MIGRATION_SQL) or
    /// [`POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL),
    /// [`AuditArchiveError::Keys`] when the ring has no active key, and [`AuditArchiveError::Audit`] when the
    /// database fails.
    pub async fn open(
        pool: PgPool,
        stores: ArchiveStores<S>,
        keys: ManagedKeys<K>,
    ) -> Result<Self, AuditArchiveError> {
        let tables = ActivityTables::open(pool.clone()).await?;
        keys.active_keys().await?;
        Ok(Self {
            tables,
            stores,
            keys: FeedKeys::new(pool, keys),
            clock: SystemClock,
        })
    }
}

impl<S: ArchiveStore, K: KeyRingStore + 'static, C: Clock> ActivityArchive<S, K, C> {
    /// Replaces the clock that times the deadline of a run and the age of an entry in [`Self::entries`].
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> ActivityArchive<S, K, D> {
        ActivityArchive {
            tables: self.tables,
            stores: self.stores,
            keys: self.keys,
            clock,
        }
    }

    /// Archives the entries that are due, the oldest first, up to a fixed number of segments.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store, the ring or the database fails, or when both stores are the same.
    pub async fn archive_feeds(&self) -> Result<ArchivedFeeds, AuditArchiveError> {
        let mut done = ArchivedFeeds::default();
        let mut start = None;
        for _ in 0..MAX_SEGMENTS {
            if start.is_none() {
                start = self.tables.oldest_due().await?;
            }
            let Some(from) = start else { break };
            let begun = ActivityRun::begin(&self.tables, &self.stores, &self.keys, &self.clock);
            let outcome = match begun.await? {
                Some(run) => run.finish(from, BATCH_ROWS).await?,
                None => FeedsOutcome::Busy,
            };
            match outcome {
                FeedsOutcome::Stored(entries) => {
                    done.segments = done.segments.saturating_add(1);
                    done.entries = done.entries.saturating_add(entries);
                    if entries < BATCH_ROWS.unsigned_abs() {
                        start = None;
                    }
                }
                FeedsOutcome::Nothing => start = None,
                FeedsOutcome::Changed => done.skipped = done.skipped.saturating_add(1),
                FeedsOutcome::Busy => {
                    done.skipped = done.skipped.saturating_add(1);
                    break;
                }
            }
        }
        Ok(done)
    }

    /// The age in seconds of the oldest entry that is due.
    pub(super) async fn oldest_due_age(&self) -> Result<Option<f64>, AuditArchiveError> {
        self.tables.oldest_due_age().await
    }

    /// Every entry of `owner` that has not expired, newest first, from PostgreSQL and from the archive. It is
    /// for the answer to an access request and not for a page of the feed.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store, the ring or the database fails, or when a block does not open.
    pub async fn entries(&self, owner: FeedOwner) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
        let Some(feed) = self.tables.feed_of(owner).await? else {
            return Ok(Vec::new());
        };
        let mut entries: BTreeMap<Uuid, ArchivedActivity> = BTreeMap::new();
        for entry in self.tables.rows_of(feed).await? {
            entries.insert(entry.id, entry);
        }
        let blocks = self.tables.blocks_of(feed).await?;
        let Some(key) = self.keys.load(&[feed]).await?.remove(&feed) else {
            return self.resolve(entries).await;
        };
        for (segment, block) in blocks {
            for entry in self.read_block(segment, &block, &key).await? {
                entries.entry(entry.id).or_insert(entry);
            }
        }
        self.resolve(entries).await
    }

    /// The entries of one block, or none when the segment expired after the caller read its row.
    async fn read_block(
        &self,
        segment: Uuid,
        block: &ActivityBlock,
        key: &RecordKey,
    ) -> Result<Vec<ArchivedActivity>, AuditArchiveError> {
        match self.stores.read_block(segment, block.range.clone()).await {
            Ok(bytes) => Ok(open_activity_block(segment, block.feed, key, &bytes)?),
            Err(ArchiveError::NotFound) => {
                let stored = self.tables.blocks_of(block.feed).await?;
                if stored.iter().any(|(id, _)| *id == segment) {
                    return Err(ArchiveError::NotFound.into());
                }
                Ok(Vec::new())
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn resolve(
        &self,
        entries: BTreeMap<Uuid, ArchivedActivity>,
    ) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
        let members: BTreeSet<Uuid> = entries
            .values()
            .filter_map(|entry| match entry.actor {
                ArchivedActor::Member(feed) => Some(feed),
                ArchivedActor::Owner | ArchivedActor::Support | ArchivedActor::System => None,
            })
            .collect();
        let members: Vec<Uuid> = members.into_iter().collect();
        let accounts = self.tables.accounts_of(&members).await?;
        let oldest = cutoff(self.clock.now(), ACTIVITY_RETENTION);
        Ok(entries
            .into_values()
            .rev()
            .filter(|entry| entry.occurred_at >= oldest)
            .map(|entry| {
                let actor = match entry.actor {
                    ArchivedActor::Owner => RecordedActor::Owner,
                    ArchivedActor::Member(feed) => accounts
                        .get(&feed)
                        .map_or(RecordedActor::FormerMember, |id| RecordedActor::Member(*id)),
                    ArchivedActor::Support => RecordedActor::Support,
                    ArchivedActor::System => RecordedActor::System,
                };
                ActivityEntry {
                    id: entry.id,
                    occurred_at: entry.occurred_at,
                    action: entry.action,
                    outcome: entry.outcome,
                    actor,
                    via: entry.via,
                    target_kind: entry.target_kind,
                    target_id: entry.target_id,
                    count: entry.count,
                }
            })
            .collect())
    }
}
