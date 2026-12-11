//! The randomness port for jitter, shared through `baukit-core`.

pub use baukit_core::rng::{Rng, SplitMixRng};

/// Clamps `fraction` into `[0, 1)`; NaN and negatives become `0`.
pub(crate) fn sanitize(fraction: f64) -> f64 {
    if fraction.is_nan() || fraction < 0.0 {
        return 0.0;
    }
    if fraction >= 1.0 {
        return 1.0 - f64::EPSILON;
    }
    fraction
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_stay_in_unit_interval() {
        let mut source = SplitMixRng::with_seed(7);
        for _ in 0..10_000 {
            let fraction = source.next_fraction();
            assert!((0.0..1.0).contains(&fraction));
        }
    }

    #[test]
    fn sanitize_clamps_out_of_range_values() {
        assert!(sanitize(f64::NAN).abs() < f64::EPSILON);
        assert!(sanitize(-1.0).abs() < f64::EPSILON);
        assert!(sanitize(1.0) < 1.0);
        assert!((sanitize(0.25) - 0.25).abs() < f64::EPSILON);
    }
}
