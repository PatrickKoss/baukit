/// The storage a customer uses after adding `requested` bytes, or `None` when that is over `limit`.
#[must_use]
pub fn quota_after(used: u64, requested: u64, limit: u64) -> Option<u64> {
    used.checked_add(requested).filter(|total| *total <= limit)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-02: an accepted request is the exact sum and stays within the limit.
    /// Bounds: none, loop-free code over every `u64`.
    /// Guards: shop_domain::quota::quota_after
    /// Mutant: crates/shop-domain/src/quota.rs: `*total <= limit` -> `*total < limit`
    #[kani::proof]
    fn quota_is_exact_and_within_the_limit() {
        let (used, requested, limit): (u64, u64, u64) = (kani::any(), kani::any(), kani::any());
        let total = u128::from(used) + u128::from(requested);
        kani::cover!(quota_after(used, requested, limit).is_some());
        match quota_after(used, requested, limit) {
            Some(after) => assert!(u128::from(after) == total && after <= limit),
            None => assert!(total > u128::from(limit)),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        /// P-01: the answer equals the sum in wider integers, or is refused over the limit.
        /// Guards: shop_domain::quota::quota_after
        /// Mutant: crates/shop-domain/src/quota.rs: `*total <= limit` -> `*total < limit`
        #[test]
        fn the_quota_equals_the_sum_in_wider_integers(
            used in prop_oneof![0_u64..8, (u64::MAX - 8)..=u64::MAX],
            requested in 0_u64..8,
            limit in prop_oneof![0_u64..8, Just(u64::MAX)],
        ) {
            let total = u128::from(used) + u128::from(requested);
            let expected = (total <= u128::from(limit)).then_some(total);
            prop_assert_eq!(quota_after(used, requested, limit).map(u128::from), expected);
        }
    }
}
