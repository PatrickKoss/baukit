//! How often each API token and each connected OAuth client may write, and how much it may spend, on
//! one day.
//!
//! [`Caller::recheck`](crate::access::Caller::recheck) counts one write for each call that names a
//! permission whose action is not `read`, in the transaction of that write. A rollback takes the
//! count back. A write of the product that does not call it is not counted, and no limit stops it.
//!
//! A day starts at midnight UTC. A credential without a limit is counted too, so a limit that the
//! user sets at noon includes the writes of the morning. A session is not counted.
//!
//! [`Caller::reserve_spend`](crate::access::Caller::reserve_spend) also adds the units that an
//! operation is about to spend, and [`return_spend`] gives them back when it spends nothing.

use std::{collections::BTreeMap, fmt, num::NonZeroU32};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use baukit_http::ApiError;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde_json::{Value, json};

use crate::client_grant::ManageUrl;

#[cfg(feature = "sqlx-postgres")]
mod postgres;
mod spend;

#[cfg(feature = "sqlx-postgres")]
pub(crate) use spend::postgres::{add_units, insert_hold, is_repeated};
#[cfg(feature = "sqlx-postgres")]
pub use spend::postgres::{erase_owner_spend_holds, purge_spend_holds, return_spend};
pub use spend::{CredentialLimits, Spend, SpendHold, spend_fits};

#[cfg(feature = "sqlx-postgres")]
pub(crate) use postgres::{count_write, limit_from_sql, limit_to_sql, purges};
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{erase_owner_credential_usage, purge_credential_usage};

/// Error code of a write above the daily limit of its credential.
///
/// It differs from `rate_limited`, because a retry before [`GrantLimitReached::resets_at`] fails
/// again.
pub const GRANT_LIMIT_REACHED_CODE: &str = "grant_limit_reached";

/// Reference PostgreSQL schema of the limits, their counter and the spend holds.
///
/// Copy it into a product migration after the tables of API tokens and client grants, and add the
/// owner foreign key with `ON DELETE CASCADE`, as the header of the file describes.
#[cfg(feature = "sqlx-postgres")]
pub const POSTGRES_CREDENTIAL_LIMITS_MIGRATION_SQL: &str =
    include_str!("../migrations/0008_baukit_auth_credential_limits.sql");

/// Returns the day in UTC on which a write at `now` counts.
#[must_use]
pub fn usage_day(now: Timestamp) -> Date {
    now.to_zoned_datetime(TimeZone::UTC).date()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LimitedBy {
    Writes,
    Spend,
}

/// An API token or an OAuth client used up what the user allows it for one day.
///
/// As a response it is `429 grant_limit_reached`. It has no `Retry-After` header, so a client that
/// waits and repeats on its own does not try again, and only this write is refused.
/// The text says whether the limit is one of writes or of spending.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantLimitReached {
    by: LimitedBy,
    limit: NonZeroU32,
    resets_at: Timestamp,
    manage_url: Option<ManageUrl>,
}

impl GrantLimitReached {
    /// Creates the denial of a write at `now`. The limit ends with the day in UTC.
    #[must_use]
    pub fn new(limit: NonZeroU32, now: Timestamp) -> Self {
        Self::by(LimitedBy::Writes, limit, now)
    }

    /// Creates the denial at `now` of a spend that would pass the daily `limit`.
    #[must_use]
    pub fn for_spend(limit: NonZeroU32, now: Timestamp) -> Self {
        Self::by(LimitedBy::Spend, limit, now)
    }

    fn by(by: LimitedBy, limit: NonZeroU32, now: Timestamp) -> Self {
        let resets_at = usage_day(now)
            .tomorrow()
            .and_then(|tomorrow| tomorrow.to_zoned_datetime(TimeZone::UTC))
            .map_or(Timestamp::MAX, |midnight| midnight.timestamp());
        Self {
            by,
            limit,
            resets_at,
            manage_url: None,
        }
    }

    /// Names the settings page on which the user changes the limit.
    #[must_use]
    pub fn with_manage_url(mut self, manage_url: Option<ManageUrl>) -> Self {
        self.manage_url = manage_url;
        self
    }

    /// Returns how many writes, or how many units of spending, the user allows for one day.
    #[must_use]
    pub const fn limit(&self) -> NonZeroU32 {
        self.limit
    }

    /// Returns the next midnight in UTC, when the count starts again.
    #[must_use]
    pub const fn resets_at(&self) -> Timestamp {
        self.resets_at
    }

    /// Returns the settings page, if [`GrantCheck`](crate::client_grant::GrantCheck) made the caller.
    #[must_use]
    pub const fn manage_url(&self) -> Option<&ManageUrl> {
        self.manage_url.as_ref()
    }

    /// Returns the denial as the `details` of an error answer: `limit`, `resetsAt` and `manageUrl`.
    #[must_use]
    pub fn details(&self) -> BTreeMap<String, Value> {
        let mut details = BTreeMap::from([
            ("limit".to_owned(), json!(self.limit.get())),
            ("resetsAt".to_owned(), json!(self.resets_at.to_string())),
        ]);
        if let Some(url) = &self.manage_url {
            details.insert("manageUrl".to_owned(), json!(url.as_str()));
        }
        details
    }
}

impl fmt::Display for GrantLimitReached {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            limit, resets_at, ..
        } = self;
        match self.by {
            LimitedBy::Writes => write!(
                formatter,
                "The daily limit of {limit} writes is reached. The next write is possible at {resets_at}."
            ),
            LimitedBy::Spend => write!(
                formatter,
                "This would pass the daily spending limit of {limit}. The day ends at {resets_at}."
            ),
        }
    }
}

impl std::error::Error for GrantLimitReached {}

impl From<GrantLimitReached> for ApiError {
    fn from(denial: GrantLimitReached) -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            GRANT_LIMIT_REACHED_CODE,
            denial.to_string(),
        )
        .with_details(denial.details())
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
    }
}

impl IntoResponse for GrantLimitReached {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().expect("valid test instant")
    }

    #[test]
    fn a_limit_ends_at_the_next_midnight_in_utc() {
        for (now, resets_at) in [
            ("2026-12-31T00:00:00Z", "2027-01-01T00:00:00Z"),
            ("2026-12-31T23:59:59.999Z", "2027-01-01T00:00:00Z"),
            ("2026-12-31T23:30:00-02:00", "2027-01-02T00:00:00Z"),
        ] {
            let denial = GrantLimitReached::new(NonZeroU32::MIN, at(now));
            assert_eq!(denial.resets_at(), at(resets_at), "{now}");
        }
        let last = GrantLimitReached::new(NonZeroU32::MIN, Timestamp::MAX);
        assert_eq!(last.resets_at(), Timestamp::MAX);
    }

    #[test]
    fn a_refused_spend_does_not_promise_that_it_fits_tomorrow() {
        let limit = NonZeroU32::new(20).expect("not zero");
        let denial = GrantLimitReached::for_spend(limit, at("2026-12-31T12:00:00Z"));
        assert_eq!(
            denial.to_string(),
            "This would pass the daily spending limit of 20. The day ends at 2027-01-01T00:00:00Z."
        );
        assert_eq!(denial.details()["limit"], 20);
    }

    #[test]
    fn the_answer_names_the_limit_and_gives_no_reason_to_retry() {
        let manage_url = ManageUrl::new("https://app.example/settings").expect("address");
        let limit = NonZeroU32::new(20).expect("not zero");
        let response = GrantLimitReached::new(limit, at("2026-12-31T12:00:00Z"))
            .with_manage_url(Some(manage_url.clone()));
        assert_eq!(
            json!(response.details()),
            json!({
                "limit": 20,
                "resetsAt": "2027-01-01T00:00:00Z",
                "manageUrl": manage_url.as_str(),
            })
        );
        let response = response.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers().get(header::RETRY_AFTER), None);
    }
}
