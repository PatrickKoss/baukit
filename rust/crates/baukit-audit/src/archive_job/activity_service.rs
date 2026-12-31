use std::{collections::BTreeMap, ops::Range};

use baukit_core::{
    clock::{Clock, SystemClock},
    maintenance::cutoff,
};
use baukit_credential_vault::{
    RecordKey,
    managed::{KeyRingStore, ManagedKeys, PostgresKeyRingStore},
};
use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    ArchiveStores, ArchivedActivity, AuditArchiveError,
    activity_run::{ActivityRun, FeedsOutcome},
    budget::Budget,
    limits::{ARCHIVE_TIME, BATCH_ROWS, MAX_CHANGED_RUNS, STRETCH_ENTRIES},
    open_activity_block,
    ownership::Ownership,
    postgres_activity::{ActivityTables, StoredBlock, resolve},
    postgres_feed_keys::FeedKeys,
    postgres_ownership::OwnerTable,
};
use crate::{
    ACTIVITY_RETENTION, ActivityEntry, ActivityPeriod, ArchiveError, ArchiveStore, FeedOwner,
    activity::{first_id_after, first_id_from},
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

    /// The newest entries of `owner` in `period`, newest first, from PostgreSQL and from the archive. They are for
    /// the answer to an access request and not for a page of the feed. Entries that expired are left out.
    ///
    /// `before` is [`ActivityStretch::next`] of the call before, with the same period, and `None` for the first.
    /// Between two calls entries may move to the archive. Each one still comes exactly once.
    ///
    /// # Errors
    ///
    /// [`AuditArchiveError`] when a store, the ring or the database fails, or when the key of the
    /// feed or a block does not open.
    pub async fn entries(
        &self,
        owner: FeedOwner,
        period: &ActivityPeriod,
        before: Option<Uuid>,
    ) -> Result<ActivityStretch, AuditArchiveError> {
        let Some(feed) = self.tables.feed_of(owner).await? else {
            return Ok(ActivityStretch::default());
        };
        let oldest = self.oldest();
        let wanted = Wanted::new(period, oldest, before);
        let read = self.stretch(feed, wanted, async || Ok(())).await?;
        Ok(ActivityStretch {
            entries: resolve(self.tables.pool(), read.entries, oldest).await?,
            next: read.next,
        })
    }

    pub(super) const fn pool(&self) -> &PgPool {
        self.tables.pool()
    }

    /// An entry before this time has expired.
    pub(super) fn oldest(&self) -> Timestamp {
        cutoff(self.clock.now(), ACTIVITY_RETENTION)
    }

    /// The key of `feed`, made when it has none. `None` when the feed is gone.
    pub(super) async fn key_of(&self, feed: Uuid) -> Result<Option<RecordKey>, AuditArchiveError> {
        let mut opened = self.keys.load_or_create(&[feed]).await?;
        match opened.unopened.remove(&feed) {
            Some(error) => Err(error),
            None => Ok(opened.keys.remove(&feed)),
        }
    }

    /// Reads the rows, waits for `between` and then reads the blocks. An entry that moves meanwhile is in both
    /// and counts once. Read the other way round it would be in neither.
    ///
    /// It gives everything from [`Stretch::next`] on and nothing older. The rows are complete down to the last
    /// one read. The blocks come newest first, so once enough entries are newer than all blocks that are left,
    /// those stay for the next call.
    pub(super) async fn stretch(
        &self,
        feed: Uuid,
        wanted: Wanted,
        between: impl AsyncFnOnce() -> Result<(), AuditArchiveError>,
    ) -> Result<Stretch, AuditArchiveError> {
        let Wanted { ids, limit } = wanted;
        let rows = self.tables.rows_within(feed, &ids, limit).await?;
        let mut floor = match rows.last() {
            Some(oldest) if rows.len() >= limit => oldest.id,
            _ => ids.start,
        };
        let mut entries: BTreeMap<Uuid, ArchivedActivity> =
            rows.into_iter().map(|entry| (entry.id, entry)).collect();
        between().await?;
        let blocks = self.tables.blocks_within(feed, &ids).await?;
        let mut opened = self.keys.load(&[feed]).await?;
        if let Some(error) = opened.unopened.remove(&feed) {
            return Err(error);
        }
        if let Some(key) = opened.keys.remove(&feed) {
            for stored in blocks {
                let newer = first_id_after(stored.last_at);
                if newer <= floor {
                    break;
                }
                if entries.range(newer..).count() >= limit {
                    floor = newer;
                    break;
                }
                for entry in self.read_block(&stored, &key).await? {
                    if (floor..ids.end).contains(&entry.id) {
                        entries.entry(entry.id).or_insert(entry);
                    }
                }
            }
        }
        Ok(Stretch {
            entries: entries.split_off(&floor),
            next: (floor > ids.start).then_some(floor),
        })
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
            ..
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
}

/// Some entries of a feed, newest first. See [`ActivityArchive::entries`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityStretch {
    pub entries: Vec<ActivityEntry>,
    /// Where the next call goes on, `None` when nothing is left.
    pub next: Option<Uuid>,
}

/// The entries that one call reads.
#[derive(Clone, Debug)]
pub(super) struct Wanted {
    pub(super) ids: Range<Uuid>,
    /// How many entries are enough. The rest of the last block comes on top.
    pub(super) limit: usize,
}

impl Wanted {
    pub(super) fn new(period: &ActivityPeriod, oldest: Timestamp, before: Option<Uuid>) -> Self {
        let start = first_id_from(period.from().max(oldest));
        let end = first_id_from(period.to());
        Self {
            ids: start..before.map_or(end, |id| id.min(end)),
            limit: STRETCH_ENTRIES,
        }
    }
}

/// What [`ActivityArchive::stretch`] read.
#[derive(Debug)]
pub(super) struct Stretch {
    pub(super) entries: BTreeMap<Uuid, ArchivedActivity>,
    pub(super) next: Option<Uuid>,
}
