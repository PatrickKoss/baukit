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
    ArchiveStores, ArchivedActivity, ArchivedActor, AuditArchiveError,
    activity_run::{ActivityRun, FeedsOutcome},
    budget::Budget,
    limits::{ARCHIVE_TIME, BATCH_ROWS, MAX_CHANGED_RUNS},
    open_activity_block,
    ownership::Ownership,
    postgres_activity::{ActivityTables, StoredBlock},
    postgres_feed_keys::FeedKeys,
    postgres_ownership::OwnerTable,
};
use crate::{
    ACTIVITY_RETENTION, ActivityEntry, ArchiveError, ArchiveStore, FeedOwner, RecordedActor,
    retention::count,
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
    /// Feeds with an entry that this version cannot read, or with a key that does not open. All their entries
    /// that are not archived yet stay in PostgreSQL.
    pub held_back: u64,
    /// The time of the call was over, or the rows kept changing, before every entry that is due had its turn.
    pub unfinished: bool,
}

impl<S: ArchiveStore, K: KeyRingStore + 'static> ActivityArchive<S, K> {
    /// `keys` seals the key of each feed. Its ring may seal other rows too.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError::MissingMigration`] without the tables of
    /// [`POSTGRES_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ARCHIVE_MIGRATION_SQL) or
    /// [`POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL`](crate::POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL),
    /// [`AuditArchiveError::MissingRight`] when the login lacks one, [`AuditArchiveError::SameStore`] when both
    /// stores have one id, [`AuditArchiveError::Keys`] when the ring
    /// has no active key, and [`AuditArchiveError::Audit`] when the
    /// database fails.
    pub async fn open(
        pool: PgPool,
        stores: ArchiveStores<S>,
        keys: ManagedKeys<K>,
    ) -> Result<Self, AuditArchiveError> {
        stores.require_two_ids()?;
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

    /// Archives the entries that are due, the oldest first, until none is left or two minutes are over. A feed that
    /// cannot be read does not stop the others.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store, the ring or the database fails, or when both stores are the same.
    /// Without a claim on the stores the errors are those of
    /// [`AuditArchive::archive_chains`](crate::AuditArchive::archive_chains).
    pub async fn archive_feeds(&self) -> Result<ArchivedFeeds, AuditArchiveError> {
        Ownership::new(OwnerTable::new(self.tables.pool().clone()), &self.stores)
            .start()
            .await?;
        let budget = Budget::new(&self.clock, ARCHIVE_TIME);
        let mut done = ArchivedFeeds::default();
        let mut held = Vec::new();
        let mut start = None;
        let mut changed = 0;
        loop {
            if start.is_none() {
                start = self.tables.oldest_due(&held).await?;
            }
            let Some(from) = start else { break };
            if budget.is_over() || changed == MAX_CHANGED_RUNS {
                done.unfinished = true;
                break;
            }
            let begun = ActivityRun::begin(&self.tables, &self.stores, &self.keys, &self.clock);
            let outcome = match begun.await? {
                Some(run) => run.finish(from, BATCH_ROWS, &mut held).await?,
                None => FeedsOutcome::Busy,
            };
            match outcome {
                FeedsOutcome::Stored(entries) => {
                    done.segments = done.segments.saturating_add(1);
                    done.entries = done.entries.saturating_add(entries);
                    changed = 0;
                    start = None;
                }
                FeedsOutcome::Nothing => start = None,
                FeedsOutcome::Changed => {
                    done.skipped = done.skipped.saturating_add(1);
                    changed = changed.saturating_add(1);
                }
                FeedsOutcome::Busy => {
                    done.skipped = done.skipped.saturating_add(1);
                    break;
                }
            }
        }
        done.held_back = count(held.len());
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
    /// [`AuditArchiveError`] when a store, the ring or the database fails, or when the key of the
    /// feed or a block does not open.
    pub async fn entries(&self, owner: FeedOwner) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
        let Some(feed) = self.tables.feed_of(owner).await? else {
            return Ok(Vec::new());
        };
        self.entries_of(feed, async || Ok(())).await
    }

    /// Reads the rows, waits for `between` and then reads the blocks. An entry that moves meanwhile is in both
    /// and counts once. Read the other way round it would be in neither.
    pub(super) async fn entries_of(
        &self,
        feed: Uuid,
        between: impl AsyncFnOnce() -> Result<(), AuditArchiveError>,
    ) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
        let mut entries: BTreeMap<Uuid, ArchivedActivity> = BTreeMap::new();
        for entry in self.tables.rows_of(feed).await? {
            entries.insert(entry.id, entry);
        }
        between().await?;
        let blocks = self.tables.blocks_of(feed).await?;
        let mut opened = self.keys.load(&[feed]).await?;
        if let Some(error) = opened.unopened.remove(&feed) {
            return Err(error);
        }
        let Some(key) = opened.keys.remove(&feed) else {
            return self.resolve(entries).await;
        };
        for stored in blocks {
            for entry in self.read_block(&stored, &key).await? {
                entries.entry(entry.id).or_insert(entry);
            }
        }
        self.resolve(entries).await
    }

    /// The entries of one block, or none when the segment expired after the caller read its row.
    async fn read_block(
        &self,
        stored: &StoredBlock,
        key: &RecordKey,
    ) -> Result<Vec<ArchivedActivity>, AuditArchiveError> {
        let StoredBlock {
            segment,
            stores,
            block,
        } = stored;
        let read = self
            .stores
            .read_block(*segment, block.range.clone(), stores);
        match read.await {
            Ok(bytes) => Ok(open_activity_block(*segment, block.feed, key, &bytes)?),
            Err(AuditArchiveError::Archive(ArchiveError::NotFound)) => {
                let left = self.tables.blocks_of(block.feed).await?;
                if left.iter().any(|kept| kept.segment == *segment) {
                    return Err(ArchiveError::NotFound.into());
                }
                Ok(Vec::new())
            }
            Err(error) => Err(error),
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
                    decision: entry.decision,
                }
            })
            .collect())
    }
}
