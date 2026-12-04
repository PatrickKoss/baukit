use baukit_ratelimit::kernels::bucket as production;
use baukit_verus::bucket as twin;

#[must_use]
pub fn admit_matches(
    tokens: u64,
    last_ms: u64,
    now_ms: u64,
    rate: u64,
    capacity: u64,
    cost: u64,
) -> bool {
    production::refill(tokens, last_ms, now_ms, rate, capacity)
        == twin::refill(tokens, last_ms, now_ms, rate, capacity)
        && production::admit(tokens, last_ms, now_ms, rate, capacity, cost)
            == twin::admit(tokens, last_ms, now_ms, rate, capacity, cost)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn unit() -> impl Strategy<Value = u64> {
        prop_oneof![0_u64..4_096, u64::MAX - 4..=u64::MAX, any::<u64>()]
    }

    proptest! {
        /// V-02: twin and production `refill` and `admit` agree on sampled inputs.
        /// Guards: baukit_ratelimit::kernels::bucket::refill
        /// Guards: baukit_ratelimit::kernels::bucket::admit
        /// Mutant: crates/baukit-ratelimit/src/kernels/bucket.rs: `now_ms.saturating_sub(last_ms)` -> `now_ms.abs_diff(last_ms)`
        #[test]
        fn admit_matches_production(
            tokens in unit(),
            last in unit(),
            now in unit(),
            rate in unit(),
            capacity in unit(),
            cost in unit(),
        ) {
            prop_assert!(admit_matches(tokens, last, now, rate, capacity, cost));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const SMALL: u64 = 15;

    fn small_or_max() -> u64 {
        let value: u64 = kani::any();
        kani::assume(value <= SMALL || value == u64::MAX);
        value
    }

    fn admit_matches_at_rate(rate: u64) {
        let last: u64 = kani::any();
        let (tokens, capacity, cost) = (small_or_max(), small_or_max(), small_or_max());
        let now = last.saturating_add(small_or_max());
        assert!(admit_matches(tokens, last, now, rate, capacity, cost));
        let (allowed, ..) = production::admit(tokens, last, now, rate, capacity, cost);
        kani::cover!(allowed && cost > 0);
        kani::cover!(!allowed);
    }

    /// V-02: twin and production `refill` and `admit` agree with a stopped refill.
    /// Bounds: rate 0; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`.
    /// Guards: baukit_ratelimit::kernels::bucket::refill
    /// Guards: baukit_ratelimit::kernels::bucket::admit
    /// Mutant: crates/baukit-ratelimit/src/kernels/bucket.rs: `rate.max(1)` -> `rate.max(2)`
    #[kani::proof]
    fn admit_equivalent_rate_zero() {
        admit_matches_at_rate(0);
    }

    /// V-02: the same with the smallest non-zero rate.
    /// Bounds: rate 1; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`.
    /// Guards: baukit_ratelimit::kernels::bucket::refill
    /// Guards: baukit_ratelimit::kernels::bucket::admit
    /// Mutant: crates/baukit-ratelimit/src/kernels/bucket.rs: `rate.max(1)` -> `rate.max(2)`
    #[kani::proof]
    fn admit_equivalent_rate_one() {
        admit_matches_at_rate(1);
    }

    /// V-02: the same with a rate that leaves a remainder in `retry_ms`.
    /// Bounds: rate 7; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`.
    /// Guards: baukit_ratelimit::kernels::bucket::refill
    /// Guards: baukit_ratelimit::kernels::bucket::admit
    /// Mutant: crates/baukit-ratelimit/src/kernels/bucket.rs: `.div_ceil(rate.max(1))` -> ` / rate.max(1)`
    #[kani::proof]
    fn admit_equivalent_rate_seven() {
        admit_matches_at_rate(7);
    }

    /// V-02: the same with a rate whose refill saturates after one millisecond.
    /// Bounds: rate `u64::MAX`; tokens, elapsed time, capacity and cost each `<= 15` or `u64::MAX`.
    /// Guards: baukit_ratelimit::kernels::bucket::refill
    /// Guards: baukit_ratelimit::kernels::bucket::admit
    /// Mutant: crates/baukit-ratelimit/src/kernels/bucket.rs: `elapsed.saturating_mul(rate)` -> `elapsed.wrapping_mul(rate)`
    #[kani::proof]
    fn admit_equivalent_rate_max() {
        admit_matches_at_rate(u64::MAX);
    }
}
