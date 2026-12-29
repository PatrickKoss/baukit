//! The rules for requests that every store follows.

use jiff::{SignedDuration, Timestamp};

use super::{
    ACTIVITY_REQUEST_LIMIT, ACTIVITY_REQUEST_WINDOW, ActivityRequest, ActivityRequestError,
    ActivityRequestState, requests::DAY_HOURS,
};

/// A request without a result after this time failed.
pub(crate) const REQUEST_DEADLINE: SignedDuration = SignedDuration::from_hours(2 * DAY_HOURS);

/// How many entries one page of a result has at most.
pub(crate) const PART_ENTRIES: usize = 200;

/// Whether a request of `created_at` still counts at `now`. The list and the limit ask this, and the purge
/// deletes exactly the requests for which it is false.
fn counts_at(created_at: Timestamp, now: Timestamp) -> bool {
    created_at.duration_until(now) < ACTIVITY_REQUEST_WINDOW
}

/// The requests that the owner sees at `now`, newest first.
pub(crate) fn listed(mut requests: Vec<ActivityRequest>, now: Timestamp) -> Vec<ActivityRequest> {
    requests.retain(|request| counts_at(request.created_at, now));
    requests.sort_unstable_by_key(|request| std::cmp::Reverse((request.created_at, request.id)));
    requests
}

/// Whether an account with these requests may make another one at `now`.
pub(crate) fn admit(
    requests: &[ActivityRequest],
    now: Timestamp,
) -> Result<(), ActivityRequestError> {
    if requests
        .iter()
        .any(|request| request.state == ActivityRequestState::Queued)
    {
        return Err(ActivityRequestError::Open);
    }
    let mut counted: Vec<Timestamp> = requests
        .iter()
        .filter(|request| request.state != ActivityRequestState::Failed)
        .map(|request| request.created_at)
        .filter(|created_at| counts_at(*created_at, now))
        .collect();
    counted.sort_unstable();
    let Some(first_to_go) = counted.iter().rev().nth(ACTIVITY_REQUEST_LIMIT - 1) else {
        return Ok(());
    };
    let left = ACTIVITY_REQUEST_WINDOW - first_to_go.duration_until(now);
    Err(ActivityRequestError::Limit {
        retry_after: left.unsigned_abs(),
    })
}

/// What a store keeps of the state. The clock decides the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredState {
    Queued,
    Ready { expires_at: Timestamp },
    Failed,
}

impl StoredState {
    pub(crate) fn at(self, created_at: Timestamp, now: Timestamp) -> ActivityRequestState {
        match self {
            Self::Queued if created_at.duration_until(now) < REQUEST_DEADLINE => {
                ActivityRequestState::Queued
            }
            Self::Queued | Self::Failed => ActivityRequestState::Failed,
            Self::Ready { expires_at } if now < expires_at => {
                ActivityRequestState::Ready { expires_at }
            }
            Self::Ready { .. } => ActivityRequestState::Expired,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use uuid::Uuid;

    use super::*;
    use crate::{ActivityError, ActivityPeriod};

    const START: Timestamp = Timestamp::UNIX_EPOCH;
    const SECOND: SignedDuration = SignedDuration::from_secs(1);

    fn made(at: Timestamp, state: ActivityRequestState) -> Result<ActivityRequest, ActivityError> {
        Ok(ActivityRequest {
            id: Uuid::new_v4(),
            period: ActivityPeriod::new(START, START + SECOND)?,
            created_at: at,
            state,
        })
    }

    #[test]
    fn the_fourth_request_waits_until_the_first_is_30_days_old() -> Result<(), ActivityError> {
        let expired = ActivityRequestState::Expired;
        let requests = [
            made(START + SECOND * 2, expired)?,
            made(START, expired)?,
            made(START + SECOND, expired)?,
        ];
        let end = START + ACTIVITY_REQUEST_WINDOW;
        let refused = admit(&requests, end - SECOND * 3);
        assert!(matches!(
            refused,
            Err(ActivityRequestError::Limit { retry_after }) if retry_after == Duration::from_secs(3)
        ));
        let last = end - SignedDuration::from_nanos(1);
        assert!(admit(&requests, last).is_err());
        assert_eq!(listed(requests.to_vec(), last).len(), 3);
        assert!(admit(&requests, end).is_ok());
        assert_eq!(listed(requests.to_vec(), end).len(), 2);
        Ok(())
    }

    #[test]
    fn a_failed_request_counts_against_nothing() -> Result<(), ActivityError> {
        let failed = made(START, ActivityRequestState::Failed)?;
        let ready = made(START, ActivityRequestState::Expired)?;
        assert!(admit(&[failed, failed, ready, ready], START + SECOND).is_ok());
        Ok(())
    }

    #[test]
    fn a_request_without_a_result_fails_after_2_days_and_a_result_expires() {
        let deadline = START + REQUEST_DEADLINE;
        let queued = StoredState::Queued;
        assert_eq!(
            queued.at(START, deadline - SECOND),
            ActivityRequestState::Queued
        );
        assert_eq!(queued.at(START, deadline), ActivityRequestState::Failed);
        let ready = StoredState::Ready {
            expires_at: deadline,
        };
        assert_eq!(
            ready.at(START, deadline - SECOND),
            ActivityRequestState::Ready {
                expires_at: deadline
            }
        );
        assert_eq!(ready.at(START, deadline), ActivityRequestState::Expired);
    }
}
