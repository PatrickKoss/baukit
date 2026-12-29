//! What the Docker-gated tests of the activity archive share.

use std::{error::Error, num::NonZeroU32};

use baukit_config::{LiveSecret, Secret};
use baukit_core::clock::SystemClock;
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStep, PostgresKeyRingStore, RingName, RootKey, RotationSchedule,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::{
    ActivityArchive, ActivityFeedKeyRows, ArchiveStores, AuditArchiveError,
    activity_run::ActivityRun,
    activity_service::{Stretch, Wanted},
    fixture::{Fixture, TestResult, one},
    postgres_activity::ActivityTables,
    postgres_feed_keys::FeedKeys,
};
use crate::{
    ACTIVITY_RETENTION, ActivityAction, ActivityActor, ActivityEntry, ActivityLog as _,
    ActivityPeriod, FeedOwner, MemoryArchiveStore, NewActivity, Outcome, PostgresActivityLog, Via,
};

pub(super) const OWNER: FeedOwner = FeedOwner::Account(Uuid::from_u128(1));
pub(super) const OTHER: FeedOwner = FeedOwner::Account(Uuid::from_u128(2));

#[derive(Clone, Copy, Debug)]
pub(super) struct Edited;

impl ActivityAction for Edited {
    fn code(&self) -> &'static str {
        "note.updated"
    }

    fn target_kind(&self) -> Option<&'static str> {
        Some("note")
    }

    fn merges_repeats(&self) -> bool {
        true
    }
}

struct NoLog;

impl KeyChangeLog<PostgresKeyRingStep> for NoLog {
    async fn record(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

pub(super) struct ActivityFixture {
    pub(super) base: Fixture,
    pub(super) log: PostgresActivityLog,
    pub(super) tables: ActivityTables,
    pub(super) ring: ManagedKeys<PostgresKeyRingStore>,
    pub(super) keys: FeedKeys<PostgresKeyRingStore>,
    pub(super) store: MemoryArchiveStore,
    pub(super) stores: ArchiveStores<MemoryArchiveStore>,
}

pub(super) fn ring_of(
    base: &Fixture,
) -> Result<ManagedKeys<PostgresKeyRingStore>, ManagedKeyError> {
    let root = Secret::new(format!("{}AQE=", "AQEB".repeat(10)));
    Ok(ManagedKeys::new(
        PostgresKeyRingStore::new(base.pool.clone()),
        RingName::new("feeds")?,
        RootKey::new(LiveSecret::fixed(root)),
    ))
}

impl ActivityFixture {
    pub(super) async fn new() -> Result<Self, Box<dyn Error>> {
        let base = Fixture::new().await?;
        for sql in [
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            crate::POSTGRES_ACTIVITY_ARCHIVE_MIGRATION_SQL,
            crate::POSTGRES_ACTIVITY_REQUESTS_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(sql).execute(&base.pool).await?;
        }
        let ring = ring_of(&base)?;
        let store = MemoryArchiveStore::new();
        let fixture = Self {
            log: PostgresActivityLog::new(base.pool.clone()),
            tables: ActivityTables::open(base.pool.clone()).await?,
            keys: FeedKeys::new(base.pool.clone(), ring.clone()),
            stores: one(&store),
            ring,
            store,
            base,
        };
        fixture.rotation()?.start(PassTime::StoreClock).await?;
        Ok(fixture)
    }

    fn rotation(
        &self,
    ) -> Result<
        KeyRotation<
            PostgresKeyRingStore,
            ActivityFeedKeyRows,
            impl KeyChangeLog<PostgresKeyRingStep>,
        >,
        ManagedKeyError,
    > {
        let schedule = RotationSchedule::default();
        KeyRotation::new(self.ring.clone(), ActivityFeedKeyRows, NoLog, schedule)
    }

    /// Replaces the data key and deletes the old one.
    pub(super) async fn rotate(&self) -> TestResult {
        self.ring.request_rotation().await?;
        let rotation = self.rotation()?;
        for hours in [0, 1, 26] {
            let at = self.base.now + jiff::SignedDuration::from_hours(hours);
            rotation.pass(PassTime::At(at)).await?;
        }
        Ok(())
    }

    pub(super) async fn record(&self, owner: FeedOwner, target: u128, days_ago: i64) -> TestResult {
        self.act(owner, ActivityActor::Owner, target, days_ago)
            .await
    }

    pub(super) async fn act(
        &self,
        owner: FeedOwner,
        actor: ActivityActor,
        target: u128,
        days_ago: i64,
    ) -> TestResult {
        let activity = NewActivity {
            owner,
            actor,
            via: Via::Session,
            action: Edited,
            target: Some(Uuid::from_u128(target)),
            count: NonZeroU32::MIN,
            outcome: Outcome::Succeeded,
            decision: None,
        };
        self.log
            .record(activity, self.base.days_ago(days_ago))
            .await?;
        Ok(())
    }

    pub(super) async fn begin(
        &self,
    ) -> Result<
        ActivityRun<'_, MemoryArchiveStore, PostgresKeyRingStore, SystemClock>,
        Box<dyn Error>,
    > {
        ActivityRun::begin(&self.tables, &self.stores, &self.keys, &SystemClock)
            .await?
            .ok_or_else(|| "busy".into())
    }

    pub(super) async fn archive(
        &self,
    ) -> Result<ActivityArchive<MemoryArchiveStore>, AuditArchiveError> {
        self.archive_with(self.stores.clone()).await
    }

    pub(super) async fn archive_with(
        &self,
        stores: ArchiveStores<MemoryArchiveStore>,
    ) -> Result<ActivityArchive<MemoryArchiveStore>, AuditArchiveError> {
        ActivityArchive::open(self.base.pool.clone(), stores, self.ring.clone()).await
    }

    /// The feed of `owner` from both places.
    pub(super) async fn feed(
        &self,
        owner: FeedOwner,
    ) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
        whole_feed(&self.archive().await?, owner).await
    }

    pub(super) async fn number_of(&self, table: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(&self.base.pool)
            .await
    }

    pub(super) async fn hot(&self) -> Result<i64, sqlx::Error> {
        self.number_of("baukit_activity_entries").await
    }
}

/// Every entry of `owner` that has not expired, one call after the other.
pub(super) async fn whole_feed(
    archive: &ActivityArchive<MemoryArchiveStore>,
    owner: FeedOwner,
) -> Result<Vec<ActivityEntry>, AuditArchiveError> {
    let end = Timestamp::now() + SignedDuration::from_mins(1);
    let period = ActivityPeriod::new(end - ACTIVITY_RETENTION, end)?;
    let mut entries = Vec::new();
    let mut before = None;
    loop {
        let read = archive.entries(owner, &period, before).await?;
        entries.extend(read.entries);
        before = read.next;
        if before.is_none() {
            return Ok(entries);
        }
    }
}

/// All ids there are, `limit` entries at a time.
pub(super) fn everything(limit: usize) -> Wanted {
    Wanted {
        ids: Uuid::nil()..Uuid::max(),
        limit,
    }
}

pub(super) fn targets_in(read: &Stretch) -> Vec<u128> {
    read.entries
        .values()
        .rev()
        .filter_map(|entry| Some(entry.target_id?.as_u128()))
        .collect()
}
