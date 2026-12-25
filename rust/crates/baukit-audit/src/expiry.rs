//! Says when an entry may go. It reads no clock and no store.
use jiff::{SignedDuration, Timestamp, civil::Date, tz::Offset};

#[cfg(any(test, feature = "test-support"))]
use crate::{DataClass, RetentionPolicy};

const BILLING_YEARS: i16 = 10;
/// The largest offset from UTC of any time zone. A sale on New Year's Eve in UTC may be one of the next year
/// where it was made.
const LATEST_LOCAL_TIME: SignedDuration = SignedDuration::from_hours(14);

/// Billing entries written before the returned instant have expired at `now`.
pub(crate) fn billing_cutoff(now: Timestamp) -> Timestamp {
    let today = Offset::UTC.to_datetime(now).date();
    Date::new(today.year().saturating_sub(BILLING_YEARS), 1, 1)
        .and_then(|first_day| Offset::UTC.to_timestamp(first_day.at(0, 0, 0, 0)))
        .and_then(|start| start.checked_sub(LATEST_LOCAL_TIME))
        .unwrap_or(Timestamp::MIN)
}

/// Whether an entry may go at `now`. `counts_from` is the time it was written, and for a consent the time
/// the consent ended. `None` is a consent that is still active, and its entry never goes.
///
/// The SQL of `PostgresAuditLog` makes the same decision with the same cutoffs.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn may_go(
    policy: &RetentionPolicy,
    class: DataClass,
    counts_from: Option<Timestamp>,
    now: Timestamp,
) -> bool {
    counts_from.is_some_and(|from| from < policy.cutoff(class, now))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const FIRST_SECOND: i64 = 946_684_800;
    const LAST_SECOND: i64 = 4_102_444_800;

    fn instant() -> impl Strategy<Value = Timestamp> {
        (FIRST_SECOND..LAST_SECOND, -1_i64..=1).prop_map(|(second, micro)| {
            Timestamp::from_microsecond(second * 1_000_000 + micro).expect("instant")
        })
    }

    fn new_year(year: i16, seconds: i64) -> Timestamp {
        let start = Offset::UTC
            .to_timestamp(Date::new(year, 1, 1).expect("new year").at(0, 0, 0, 0))
            .expect("instant");
        start + SignedDuration::from_secs(seconds)
    }

    /// Instants around New Year, where a year is off by one first.
    fn around_new_year() -> impl Strategy<Value = Timestamp> {
        (2001_i16..2090, -90_000_i64..90_000).prop_map(|(year, seconds)| new_year(year, seconds))
    }

    /// Mostly a sale and a check around New Year, with about ten years between them.
    fn sale_and_check() -> impl Strategy<Value = (Timestamp, Timestamp)> {
        let ten_years = (
            2001_i16..2070,
            -90_000_i64..90_000,
            9_i16..=12,
            -90_000_i64..90_000,
        )
            .prop_map(|(year, sold, later, now)| {
                (new_year(year, sold), new_year(year + later, now))
            });
        prop_oneof![1 => (any_instant(), any_instant()), 3 => ten_years]
    }

    fn any_instant() -> impl Strategy<Value = Timestamp> {
        prop_oneof![instant(), around_new_year()]
    }

    proptest! {
        /// P-54: a billing entry stays until 10 years after the end of its calendar year have passed and
        /// then goes, and no setting of the policy shortens that.
        /// Guards: baukit_audit::expiry::billing_cutoff
        /// Guards: baukit_audit::expiry::may_go
        /// Mutant: crates/baukit-audit/src/expiry.rs: `saturating_sub(BILLING_YEARS), 1, 1)` -> `saturating_sub(BILLING_YEARS), today.month(), today.day())`
        /// Mutant: crates/baukit-audit/src/expiry.rs: `checked_sub(LATEST_LOCAL_TIME)` -> `checked_sub(SignedDuration::ZERO)`
        #[test]
        fn a_billing_entry_stays_ten_years_after_the_end_of_its_year(
            (sold, now) in sale_and_check(),
            days in 1_i64..4000,
        ) {
            let policy = DataClass::ALL
                .into_iter()
                .filter(|class| *class != DataClass::Billing)
                .try_fold(RetentionPolicy::default(), |policy, class| policy.with_days(class, days))
                .expect("policy");
            let latest_local = sold + SignedDuration::from_hours(14);
            let year_of_sale = Offset::UTC.to_datetime(latest_local).year();
            let full_years_since = Offset::UTC.to_datetime(now).year() - year_of_sale - 1;
            prop_assert_eq!(
                may_go(&policy, DataClass::Billing, Some(sold), now),
                full_years_since >= 10
            );
        }

        /// P-55: the entry of an active consent never goes. After the end of the consent it stays for the
        /// whole period.
        /// Guards: baukit_audit::expiry::may_go
        /// Mutant: crates/baukit-audit/src/expiry.rs: `counts_from.is_some_and(` -> `counts_from.is_none_or(`
        /// Mutant: crates/baukit-audit/src/expiry.rs: `from < policy.cutoff(class, now)` -> `from <= policy.cutoff(class, now)`
        #[test]
        fn a_consent_entry_stays_while_active_and_for_the_period_after(
            ended in any_instant(),
            now in any_instant(),
            days in 1_i64..4000,
        ) {
            let policy = RetentionPolicy::default()
                .with_days(DataClass::Consent, days)
                .expect("policy");
            let period = SignedDuration::from_hours(24 * days);
            prop_assert!(!may_go(&policy, DataClass::Consent, None, now));
            prop_assert_eq!(
                may_go(&policy, DataClass::Consent, Some(ended), now),
                now.duration_since(ended) > period
            );
            prop_assert!(!may_go(&policy, DataClass::Consent, Some(ended), ended + period));
        }
    }

    #[test]
    fn the_retention_of_billing_entries_cannot_be_set() {
        let set = RetentionPolicy::default().with_days(DataClass::Billing, 30);
        assert!(set.is_err());
    }
}
