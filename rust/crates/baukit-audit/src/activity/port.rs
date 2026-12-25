use std::{num::NonZeroU32, sync::Arc};

use baukit_core::{
    maintenance::{PURGE_BATCH, PurgeBatch, Purges},
    pagination::{Page, PageParams},
};
use jiff::{SignedDuration, Timestamp};
#[cfg(feature = "postgres")]
use sqlx::PgConnection;

use super::{ActivityAction, ActivityEntry, ActivityError, ActivityFilter, FeedOwner, NewActivity};

const RETENTION_DAYS: i64 = 400;
const DAY_HOURS: i64 = 24;

/// How long an entry lives.
pub const ACTIVITY_RETENTION: SignedDuration =
    SignedDuration::from_hours(RETENTION_DAYS * DAY_HOURS);

/// The activity feed port. Every method acts on the feed of one owner except
/// [`ActivityLog::delete_expired`].
pub trait ActivityLog: Send + Sync {
    /// Adds `activity` to the feed of its owner, or counts it in an entry that is at most 10
    /// minutes old when [`ActivityAction::merges_repeats`] says so.
    ///
    /// Two activities count in one entry when owner, actor, credential, action, target and outcome
    /// are the same. An activity without a target always gets an entry of its own.
    fn record<A: ActivityAction>(
        &self,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), ActivityError>> + Send;

    /// One page of the owner's feed, newest first.
    fn list(
        &self,
        owner: FeedOwner,
        filter: &ActivityFilter,
        page: &PageParams,
    ) -> impl Future<Output = Result<Page<ActivityEntry>, ActivityError>> + Send;

    /// Deletes the owner's feed with all its entries. Returns whether one existed.
    fn forget(&self, owner: FeedOwner) -> impl Future<Output = Result<bool, ActivityError>> + Send;

    /// Deletes up to `limit` entries older than [`ACTIVITY_RETENTION`] at `now`, over all owners.
    /// Returns how many.
    fn delete_expired(
        &self,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, ActivityError>> + Send;
}

/// [`ActivityLog`] inside a transaction of the caller, so the feed commits or rolls back with the
/// change it tells about.
#[cfg(feature = "postgres")]
pub trait TransactionalActivityLog: ActivityLog {
    /// [`ActivityLog::record`] on `connection`.
    ///
    /// The first activity of an owner creates the feed. Call it behind the erasure fence, or a late
    /// write gives an erased account a new feed.
    ///
    /// Two kinds of transactions wait until this one ends. One records the same repeat. Record right
    /// after the change itself, whose row lock makes the same two transactions wait anyway. The other
    /// needs a feed that this transaction creates, for the first activity of its owner or of the
    /// acting member. Once the feed is committed, different activities of one owner do not wait.
    fn record_in<A: ActivityAction>(
        &self,
        connection: &mut PgConnection,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> impl Future<Output = Result<(), ActivityError>> + Send;

    /// [`ActivityLog::forget`] on `connection`, for the erasure of an account.
    fn forget_in(
        &self,
        connection: &mut PgConnection,
        owner: FeedOwner,
    ) -> impl Future<Output = Result<bool, ActivityError>> + Send;
}

/// The purge of `baukit_activity_entries` for the maintenance run.
#[must_use]
pub fn activity_purges<L: ActivityLog + 'static>(log: L) -> Purges {
    let log = Arc::new(log);
    Purges::new().with("baukit_activity_entries", move |now| {
        let log = Arc::clone(&log);
        async move {
            let deleted = log.delete_expired(now, PURGE_BATCH).await?;
            Ok::<_, ActivityError>(PurgeBatch::of(deleted, PURGE_BATCH))
        }
    })
}
