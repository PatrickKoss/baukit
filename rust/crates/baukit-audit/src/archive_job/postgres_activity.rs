//! Every statement of the archive on the activity log and its blocks.

use std::{collections::BTreeMap, ops::Range};

use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use super::{
    ActivityBlock, ArchivedActivity, ArchivedActor, AuditArchiveError, SegmentKind, SegmentObject,
    limits::{DUE_DAYS, SPAN_DAYS},
    postgres::{ArchiveTables, Committed, ObjectFacts, lock_row, record_objects, require_rights},
};
use crate::{
    ACTIVITY_RETENTION, ActivityEntry, AuditError, FeedOwner, RecordedActor,
    activity::{EntryColumns, UNKNOWN_ACTOR, time_of},
    postgres::to_i64,
    retention::count,
};

const MIGRATION: &str = "0005_baukit_activity_archive.sql";

/// What the login of the job needs beside `SELECT` and the rights on the tables of the archive.
const RIGHTS: &[(&str, &[&str])] = &[
    ("baukit_activity_entries", &["DELETE"]),
    ("baukit_activity_feeds", &["UPDATE"]),
    ("baukit_activity_feed_keys", &["INSERT"]),
    ("baukit_activity_blocks", &["INSERT"]),
];

/// The entries of one run, by feed.
pub(super) type Feeds = BTreeMap<Uuid, Vec<ArchivedActivity>>;

/// What one read of the activity log found.
#[derive(Debug, Default)]
pub(super) struct ReadFeeds {
    pub(super) feeds: Feeds,
    /// Feeds with a row that this version cannot read. None of their entries is in `feeds`.
    pub(super) unreadable: BTreeMap<Uuid, AuditArchiveError>,
}

/// A segment with entries of a feed, and the place of its block there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredBlock {
    pub(super) segment: Uuid,
    /// The ids of the stores with its copies.
    pub(super) stores: Vec<String>,
    /// The time of the newest entry in the segment, of any feed.
    pub(super) last_at: Timestamp,
    pub(super) block: ActivityBlock,
}

/// The object of a run and the place of each feed in it.
#[derive(Debug)]
pub(super) struct SealedFeeds {
    pub(super) object: SegmentObject,
    pub(super) blocks: Vec<ActivityBlock>,
}

/// The activity log, its keys and its blocks in the archive.
#[derive(Clone, Debug)]
pub(super) struct ActivityTables {
    tables: ArchiveTables,
}

impl ActivityTables {
    /// Fails without the tables of both migrations.
    pub(super) async fn open(pool: PgPool) -> Result<Self, AuditArchiveError> {
        let tables = ArchiveTables::open(pool).await?;
        let complete: bool = sqlx::query_scalar(
            "SELECT to_regclass('baukit_activity_feed_keys') IS NOT NULL \
             AND to_regclass('baukit_activity_blocks') IS NOT NULL",
        )
        .fetch_one(tables.pool())
        .await?;
        if !complete {
            return Err(AuditArchiveError::MissingMigration(MIGRATION));
        }
        require_rights(tables.pool(), RIGHTS).await?;
        Ok(Self { tables })
    }

    pub(super) const fn pool(&self) -> &PgPool {
        self.tables.pool()
    }

    /// The oldest entry that has not expired, when it is due and not of a feed in `without`.
    pub(super) async fn oldest_due(
        &self,
        without: &[Uuid],
    ) -> Result<Option<SqlxTimestamp>, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT min(occurred_at) FROM baukit_activity_entries \
             WHERE occurred_at >= now() - make_interval(secs => $1) \
               AND occurred_at < now() - make_interval(days => $2) AND feed <> ALL($3)",
        )
        .bind(ACTIVITY_RETENTION.as_secs_f64())
        .bind(DUE_DAYS)
        .bind(without)
        .fetch_one(self.tables.pool())
        .await?)
    }

    /// The age in seconds of the oldest entry that is due, of any feed.
    pub(super) async fn oldest_due_age(&self) -> Result<Option<f64>, AuditArchiveError> {
        let oldest = self.oldest_due(&[]).await?;
        Ok(
            sqlx::query_scalar("SELECT extract(epoch FROM now() - $1::timestamptz)::float8")
                .bind(oldest)
                .fetch_one(self.tables.pool())
                .await?,
        )
    }

    pub(super) async fn begin(
        &self,
        segment: Uuid,
        stores: &[String],
    ) -> Result<bool, AuditArchiveError> {
        self.tables
            .begin(SegmentKind::Activity, None, segment, stores)
            .await
    }

    pub(super) async fn give_up(&self, segment: Uuid) -> Result<(), AuditArchiveError> {
        self.tables.give_up(segment).await
    }

    /// Reads up to `rows` entries of the days that begin at `start`, one feed after the other, without the
    /// feeds in `without`.
    pub(super) async fn read(
        &self,
        start: SqlxTimestamp,
        rows: i64,
        without: &[Uuid],
    ) -> Result<ReadFeeds, AuditArchiveError> {
        let read = sqlx::query(
            "SELECT * FROM baukit_activity_entries \
             WHERE occurred_at >= greatest($1, now() - make_interval(secs => $2)) \
               AND occurred_at < $1 + make_interval(days => $3) AND feed <> ALL($5) \
             ORDER BY feed, id LIMIT $4",
        )
        .bind(start)
        .bind(ACTIVITY_RETENTION.as_secs_f64())
        .bind(SPAN_DAYS)
        .bind(rows)
        .bind(without)
        .fetch_all(self.tables.pool())
        .await?;
        let mut found = ReadFeeds::default();
        for row in &read {
            let feed = row.try_get("feed")?;
            match entry_from_row(row) {
                Ok(entry) => found.feeds.entry(feed).or_default().push(entry),
                Err(error) => {
                    found.unreadable.entry(feed).or_insert(error);
                }
            }
        }
        let ReadFeeds { feeds, unreadable } = &mut found;
        feeds.retain(|feed, _| !unreadable.contains_key(feed));
        Ok(found)
    }

    /// Records the segment and deletes exactly the entries it holds, in one transaction. A feed that was
    /// erased meanwhile gets no block, and its bytes in the object have no key any more.
    pub(super) async fn commit(
        &self,
        segment: Uuid,
        sealed: &SealedFeeds,
        feeds: &Feeds,
    ) -> Result<Committed, AuditArchiveError> {
        let mut transaction = self.tables.pool().begin().await?;
        if !lock_row(&mut transaction, segment).await? {
            return Ok(Committed::Lost);
        }
        let blocks = lock_feeds(&mut transaction, &sealed.blocks).await?;
        let held: Vec<(Uuid, &ArchivedActivity)> = blocks
            .iter()
            .filter_map(|block| Some((block.feed, feeds.get(&block.feed)?)))
            .flat_map(|(feed, entries)| entries.iter().map(move |entry| (feed, entry)))
            .collect();
        if held.is_empty() {
            return Ok(Committed::Changed);
        }
        record(&mut transaction, segment, &held).await?;
        record_objects(
            &mut transaction,
            segment,
            std::slice::from_ref(&sealed.object),
            |_| ObjectFacts::default(),
        )
        .await?;
        record_blocks(&mut transaction, segment, &blocks).await?;
        let entries = count(held.len());
        if delete_entries(&mut transaction, &held).await? != entries {
            return Ok(Committed::Changed);
        }
        transaction.commit().await?;
        Ok(Committed::Stored(entries))
    }

    pub(super) async fn feed_of(
        &self,
        owner: FeedOwner,
    ) -> Result<Option<Uuid>, AuditArchiveError> {
        Ok(sqlx::query_scalar(
            "SELECT feed FROM baukit_activity_feeds WHERE owner_kind = $1 AND owner_id = $2",
        )
        .bind(owner.kind())
        .bind(owner.id())
        .fetch_optional(self.tables.pool())
        .await?)
    }

    /// The newest `limit` entries of `feed` with these ids that are still rows, newest first.
    pub(super) async fn rows_within(
        &self,
        feed: Uuid,
        ids: &Range<Uuid>,
        limit: usize,
    ) -> Result<Vec<ArchivedActivity>, AuditArchiveError> {
        let rows = sqlx::query(
            "SELECT * FROM baukit_activity_entries \
             WHERE feed = $1 AND id >= $2 AND id < $3 ORDER BY id DESC LIMIT $4",
        )
        .bind(feed)
        .bind(ids.start)
        .bind(ids.end)
        .bind(to_i64(count(limit))?)
        .fetch_all(self.tables.pool())
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    /// The segments that hold entries of `feed` and reach into the time of `ids`, with the place of its block.
    /// The one with the newest entry comes first.
    pub(super) async fn blocks_within(
        &self,
        feed: Uuid,
        ids: &Range<Uuid>,
    ) -> Result<Vec<StoredBlock>, AuditArchiveError> {
        let rows: Vec<(Uuid, Vec<String>, SqlxTimestamp, i64, i64)> = sqlx::query_as(
            "SELECT block.segment, segment.stores, segment.last_at, block.first_byte, block.end_byte \
             FROM baukit_activity_blocks AS block \
             JOIN baukit_audit_archive_segments AS segment ON segment.id = block.segment \
             WHERE block.feed = $1 AND segment.status = 'stored' \
               AND segment.last_at >= $2 AND segment.first_at <= $3 \
             ORDER BY segment.last_at DESC, block.segment",
        )
        .bind(feed)
        .bind(time_of(ids.start).to_sqlx())
        .bind(time_of(ids.end).to_sqlx())
        .fetch_all(self.tables.pool())
        .await?;
        rows.into_iter()
            .map(|(segment, stores, last_at, first, end)| {
                let byte = |at: i64| {
                    u64::try_from(at)
                        .map_err(|_| AuditError::Corrupt("the place of a block is negative"))
                };
                let range = byte(first)?..byte(end)?;
                Ok(StoredBlock {
                    segment,
                    stores,
                    last_at: last_at.to_jiff(),
                    block: ActivityBlock { feed, range },
                })
            })
            .collect()
    }

    /// All segments that hold entries of `feed`.
    pub(super) async fn blocks_of(
        &self,
        feed: Uuid,
    ) -> Result<Vec<StoredBlock>, AuditArchiveError> {
        self.blocks_within(feed, &(Uuid::nil()..Uuid::max())).await
    }
}

/// `entries` as their owner may see them, newest first and without the ones before `oldest`. An erased member
/// has no feed any more and shows as a former one.
pub(super) async fn resolve(
    pool: &PgPool,
    entries: BTreeMap<Uuid, ArchivedActivity>,
    oldest: Timestamp,
) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
    let mut members: Vec<Uuid> = entries
        .values()
        .filter_map(|entry| match entry.actor {
            ArchivedActor::Member(feed) => Some(feed),
            ArchivedActor::Owner | ArchivedActor::Support | ArchivedActor::System => None,
        })
        .collect();
    members.sort_unstable();
    members.dedup();
    let accounts = accounts_of(pool, &members).await?;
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

/// The accounts that own `feeds`. An erased one has no feed.
async fn accounts_of(
    pool: &PgPool,
    feeds: &[Uuid],
) -> Result<BTreeMap<Uuid, Uuid>, AuditArchiveError> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT feed, owner_id FROM baukit_activity_feeds \
         WHERE feed = ANY ($1) AND owner_kind = 'account'",
    )
    .bind(feeds)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

fn entry_from_row(row: &PgRow) -> Result<ArchivedActivity, AuditArchiveError> {
    let actor = match (row.try_get("actor_kind")?, row.try_get("actor_feed")?) {
        ("self", None) => ArchivedActor::Owner,
        ("member", Some(feed)) => ArchivedActor::Member(feed),
        ("support", None) => ArchivedActor::Support,
        ("system", None) => ArchivedActor::System,
        _ => return Err(UNKNOWN_ACTOR.into()),
    };
    let columns = EntryColumns::read(row)?;
    Ok(ArchivedActivity {
        id: columns.id,
        occurred_at: columns.occurred_at,
        action: columns.action,
        outcome: columns.outcome,
        actor,
        via: columns.via,
        target_kind: columns.target_kind,
        target_id: columns.target_id,
        count: columns.count,
        decision: columns.decision,
    })
}

/// The blocks whose feed still has its key. An erasure of one of them waits for this transaction.
async fn lock_feeds(
    connection: &mut PgConnection,
    blocks: &[ActivityBlock],
) -> Result<Vec<ActivityBlock>, AuditArchiveError> {
    let feeds: Vec<Uuid> = blocks.iter().map(|block| block.feed).collect();
    let kept: Vec<Uuid> = sqlx::query_scalar(
        "SELECT feed.feed FROM baukit_activity_feeds AS feed \
         JOIN baukit_activity_feed_keys AS sealed ON sealed.feed = feed.feed \
         WHERE feed.feed = ANY ($1) ORDER BY feed.feed FOR KEY SHARE OF feed",
    )
    .bind(feeds)
    .fetch_all(connection)
    .await?;
    Ok(blocks
        .iter()
        .filter(|block| kept.binary_search(&block.feed).is_ok())
        .cloned()
        .collect())
}

async fn record(
    connection: &mut PgConnection,
    segment: Uuid,
    held: &[(Uuid, &ArchivedActivity)],
) -> Result<(), AuditArchiveError> {
    let times = || held.iter().map(|(_, entry)| entry.occurred_at);
    sqlx::query(
        "UPDATE baukit_audit_archive_segments SET status = 'stored', first_at = $2, last_at = $3 \
         WHERE id = $1",
    )
    .bind(segment)
    .bind(times().min().map(|at| at.to_sqlx()))
    .bind(times().max().map(|at| at.to_sqlx()))
    .execute(connection)
    .await?;
    Ok(())
}

async fn record_blocks(
    connection: &mut PgConnection,
    segment: Uuid,
    blocks: &[ActivityBlock],
) -> Result<(), AuditArchiveError> {
    let bytes = |of: fn(&ActivityBlock) -> u64| -> Result<Vec<i64>, AuditError> {
        blocks.iter().map(|block| to_i64(of(block))).collect()
    };
    sqlx::query(
        "INSERT INTO baukit_activity_blocks (feed, segment, first_byte, end_byte) \
         SELECT feed, $1, first_byte, end_byte \
         FROM unnest($2::uuid[], $3::bigint[], $4::bigint[]) AS block (feed, first_byte, end_byte)",
    )
    .bind(segment)
    .bind(blocks.iter().map(|block| block.feed).collect::<Vec<_>>())
    .bind(bytes(|block| block.range.start)?)
    .bind(bytes(|block| block.range.end)?)
    .execute(connection)
    .await?;
    Ok(())
}

/// Deletes the entries by their ids. One that counted a repeat after the run read it stays, so the number
/// is too small and the caller rolls back.
async fn delete_entries(
    connection: &mut PgConnection,
    held: &[(Uuid, &ArchivedActivity)],
) -> Result<u64, AuditArchiveError> {
    let counts: Vec<i64> = held
        .iter()
        .map(|(_, entry)| to_i64(entry.count.get()))
        .collect::<Result<_, _>>()?;
    Ok(sqlx::query(
        "DELETE FROM baukit_activity_entries AS entry \
         USING unnest($1::uuid[], $2::uuid[], $3::bigint[]) AS held (feed, id, item_count) \
         WHERE entry.feed = held.feed AND entry.id = held.id AND entry.item_count = held.item_count",
    )
    .bind(held.iter().map(|(feed, _)| *feed).collect::<Vec<_>>())
    .bind(held.iter().map(|(_, entry)| entry.id).collect::<Vec<_>>())
    .bind(counts)
    .execute(connection)
    .await?
    .rows_affected())
}
