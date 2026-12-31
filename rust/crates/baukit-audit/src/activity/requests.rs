use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;
use uuid::Uuid;

use super::{ACTIVITY_RETENTION, ActivityEntry, ActivityError};

pub(super) const DAY_HOURS: i64 = 24;

/// How long a result opens after it became ready.
pub const ACTIVITY_RESULT_LIFE: SignedDuration = SignedDuration::from_hours(7 * DAY_HOURS);

/// How long a request counts against [`ACTIVITY_REQUEST_LIMIT`] and stays in the list. After that it is deleted.
pub const ACTIVITY_REQUEST_WINDOW: SignedDuration = SignedDuration::from_hours(30 * DAY_HOURS);

/// How many requests an account may make within [`ACTIVITY_REQUEST_WINDOW`]. A failed one does not count.
pub const ACTIVITY_REQUEST_LIMIT: usize = 3;

/// The time that an account asks for. A period that exists is within the limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityPeriod {
    from: Timestamp,
    to: Timestamp,
}

impl ActivityPeriod {
    /// Entries at `from` or later and before `to`.
    ///
    /// # Errors
    ///
    /// [`ActivityError::InvalidInput`] when the period is empty or longer than [`ACTIVITY_RETENTION`].
    pub fn new(from: Timestamp, to: Timestamp) -> Result<Self, ActivityError> {
        if from >= to {
            return Err(ActivityError::InvalidInput("the period is empty"));
        }
        if from.duration_until(to) > ACTIVITY_RETENTION {
            return Err(ActivityError::InvalidInput(
                "the period is longer than 400 days",
            ));
        }
        Ok(Self { from, to })
    }

    #[must_use]
    pub const fn from(&self) -> Timestamp {
        self.from
    }

    #[must_use]
    pub const fn to(&self) -> Timestamp {
        self.to
    }
}

/// The account that asks for its archived activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityRequester<'a> {
    /// The id of the account in its feed, [`FeedOwner::Account`](super::FeedOwner::Account).
    pub account: Uuid,
    /// The name of the same account in an [`AuditAction`](crate::AuditAction), its authentication subject.
    pub subject: &'a str,
}

/// How far a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityRequestState {
    /// A worker has not finished it yet.
    Queued,
    /// The result opens until `expires_at`.
    Ready { expires_at: Timestamp },
    /// It has no result and counts against no limit.
    Failed,
    /// The result is gone.
    Expired,
}

/// One request of an account for its archived activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityRequest {
    pub id: Uuid,
    pub period: ActivityPeriod,
    pub created_at: Timestamp,
    pub state: ActivityRequestState,
}

/// One page of a result, newest first. Entries that expired meanwhile are left out, so a page can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityResultPage {
    pub entries: Vec<ActivityEntry>,
    /// The number of the next page.
    pub next: Option<u32>,
}

/// Why [`ActivityRequests::ask`] made no request.
#[derive(Debug, Error)]
pub enum ActivityRequestError {
    #[error("the account has no activity feed")]
    NoFeed,
    /// The account has a request that is not finished.
    #[error("another request is open")]
    Open,
    /// The account made [`ACTIVITY_REQUEST_LIMIT`] requests within [`ACTIVITY_REQUEST_WINDOW`].
    #[error("the account made too many requests")]
    Limit { retry_after: Duration },
    #[error(transparent)]
    Activity(#[from] ActivityError),
}

/// The port for requests of accounts for their archived activity. A request of another account does not exist
/// for any method.
pub trait ActivityRequests: Send + Sync {
    /// Records a request for the entries in `period`. A worker collects them later.
    fn ask(
        &self,
        requester: ActivityRequester<'_>,
        period: ActivityPeriod,
    ) -> impl Future<Output = Result<ActivityRequest, ActivityRequestError>> + Send;

    /// The requests of `account` within [`ACTIVITY_REQUEST_WINDOW`], newest first.
    fn list(
        &self,
        account: Uuid,
    ) -> impl Future<Output = Result<Vec<ActivityRequest>, ActivityError>> + Send;

    /// The page `number` of the result, from 0. `None` when the account has no such request, and when the result
    /// is not ready, expired or has no such page.
    fn read(
        &self,
        account: Uuid,
        request: Uuid,
        number: u32,
    ) -> impl Future<Output = Result<Option<ActivityResultPage>, ActivityError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Timestamp = Timestamp::UNIX_EPOCH;
    const SECOND: SignedDuration = SignedDuration::from_secs(1);

    #[test]
    fn a_period_has_an_end_after_its_start_and_at_most_400_days() {
        let end = START + ACTIVITY_RETENTION;
        assert!(ActivityPeriod::new(START, end).is_ok());
        assert!(ActivityPeriod::new(START, end + SECOND).is_err());
        assert!(ActivityPeriod::new(START, START).is_err());
        assert!(ActivityPeriod::new(end, START).is_err());
    }
}
