use std::num::NonZeroU32;

use uuid::Uuid;

#[cfg(feature = "sqlx-postgres")]
pub(super) mod postgres;

/// The daily limits that the user set on an API token or a connected OAuth client.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CredentialLimits {
    /// Most writes on one day in UTC, or `None` for no limit.
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units on one day in UTC, or `None` for no limit.
    pub spend_limit_per_day: Option<NonZeroU32>,
}

/// What one operation of the product is about to spend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spend {
    /// The product's ID of the operation, the same in every retry. Use it as the idempotency key of
    /// the credit reservation too.
    pub operation_id: Uuid,
    /// The credits to reserve, or another unit of the product. 0 holds nothing.
    pub units: u32,
}

/// How [`reserve_spend`](crate::client_grant::reserve_spend) counted a [`Spend`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpendHold {
    /// Nothing counts, because the spend is 0 or the caller has no credential, like a session.
    Uncounted,
    /// The units count for the day of this call.
    Counted,
    /// An earlier call with the same operation ID counted the units. This one counted nothing.
    Repeated,
}

/// Returns whether `units` more stay within `limit` on a day that has `spent` already.
#[must_use]
pub fn spend_fits(spent: u64, units: u32, limit: NonZeroU32) -> bool {
    limit
        .get()
        .checked_sub(units)
        .is_some_and(|room| spent <= u64::from(room))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spend_fits_up_to_the_limit_without_overflow() {
        let limit = NonZeroU32::new(10).expect("not zero");
        for (spent, units, fits) in [
            (0, 10, true),
            (0, 11, false),
            (7, 3, true),
            (7, 4, false),
            (10, 0, true),
            (11, 0, false),
            (u64::MAX, u32::MAX, false),
        ] {
            assert_eq!(spend_fits(spent, units, limit), fits, "{spent} + {units}");
        }
        assert!(spend_fits(0, u32::MAX, NonZeroU32::MAX));
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-25: a spend fits exactly when the sum in integers without a bound is at most the limit, so no
    /// overflow lets a spend pass. The counter statement in PostgreSQL has the same two comparisons.
    /// Bounds: every `u64` spent, `u32` units and non-zero `u32` limit, no loops.
    /// Guards: baukit_auth::credential_usage::spend::spend_fits
    /// Mutant: crates/baukit-auth/src/credential_usage/spend.rs: `spent <= u64::from(room)` -> `spent < u64::from(room)`
    #[kani::proof]
    fn a_spend_fits_iff_the_exact_sum_is_within_the_limit() {
        let spent: u64 = kani::any();
        let units: u32 = kani::any();
        let limit: NonZeroU32 = kani::any();
        let fits = spend_fits(spent, units, limit);
        let sum = u128::from(spent) + u128::from(units);
        assert_eq!(fits, sum <= u128::from(limit.get()));
        kani::cover!(fits && units > 0);
        kani::cover!(!fits && units <= limit.get());
    }
}
