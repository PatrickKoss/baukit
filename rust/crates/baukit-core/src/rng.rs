//! The randomness ports.
//!
//! [`Rng`] spreads retries and schedules work: jitter, backoff and
//! scheduling. It may be seeded anywhere, and [`SplitMixRng::with_seed`]
//! makes a run repeatable.
//!
//! [`SecretRng`] makes tokens, link secrets and keys. Its only production
//! adapter is [`OsSecretRng`], the operating system CSPRNG. This crate has
//! no seeded [`SecretRng`]; the seeded one lives in `baukit-test` behind its
//! `test-support` feature, so production code cannot reach it. A seeded
//! [`Rng`] is not a [`SecretRng`]:
//!
//! ```compile_fail
//! use baukit_core::rng::{SecretRng, SplitMixRng};
//!
//! fn secret(rng: &impl SecretRng) {
//!     let mut bytes = [0_u8; 32];
//!     let _ = rng.fill_secret(&mut bytes);
//! }
//!
//! secret(&SplitMixRng::with_seed(7));
//! ```

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Arc;

use thiserror::Error;

const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
const SPLITMIX_MUL_1: u64 = 0xBF58_476D_1CE4_E5B9;
const SPLITMIX_MUL_2: u64 = 0x94D0_49BB_1331_11EB;
const FRACTION_SCALE: f64 = 4_294_967_296.0;
const HIGH_HALF_SHIFT: u32 = 32;

/// Non-cryptographic randomness for jitter, backoff and scheduling.
pub trait Rng: Send {
    /// Returns the next 64 random bits.
    fn next_u64(&mut self) -> u64;

    /// Returns a value in `[0, 1)`.
    fn next_fraction(&mut self) -> f64 {
        let high = u32::try_from(self.next_u64() >> HIGH_HALF_SHIFT).unwrap_or(0);
        f64::from(high) / FRACTION_SCALE
    }
}

impl<R: Rng + ?Sized> Rng for Box<R> {
    fn next_u64(&mut self) -> u64 {
        (**self).next_u64()
    }

    fn next_fraction(&mut self) -> f64 {
        (**self).next_fraction()
    }
}

impl<R: Rng + ?Sized> Rng for &mut R {
    fn next_u64(&mut self) -> u64 {
        (**self).next_u64()
    }

    fn next_fraction(&mut self) -> f64 {
        (**self).next_fraction()
    }
}

/// SplitMix64 generator. Not cryptographic, only meant to spread work.
#[derive(Debug, Clone)]
pub struct SplitMixRng {
    state: u64,
}

impl SplitMixRng {
    /// Seeds the generator from the process-random [`RandomState`].
    #[must_use]
    pub fn from_entropy() -> Self {
        Self::with_seed(RandomState::new().hash_one(SPLITMIX_GAMMA))
    }

    /// Seeds the generator with a fixed value.
    #[must_use]
    pub const fn with_seed(seed: u64) -> Self {
        Self { state: seed }
    }
}

impl Default for SplitMixRng {
    fn default() -> Self {
        Self::from_entropy()
    }
}

impl Rng for SplitMixRng {
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(SPLITMIX_GAMMA);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(SPLITMIX_MUL_1);
        z = (z ^ (z >> 27)).wrapping_mul(SPLITMIX_MUL_2);
        z ^ (z >> 31)
    }
}

/// The secret generator could not produce bytes.
#[derive(Debug, Error, Clone, Copy, Eq, PartialEq)]
#[error("the secret random generator failed")]
pub struct SecretRngError;

/// Cryptographic randomness for tokens, link secrets and keys.
pub trait SecretRng: Send + Sync {
    /// Fills `dest` with unpredictable bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SecretRngError`] when the generator cannot produce bytes.
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError>;
}

impl<S: SecretRng + ?Sized> SecretRng for Arc<S> {
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError> {
        (**self).fill_secret(dest)
    }
}

impl<S: SecretRng + ?Sized> SecretRng for &S {
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError> {
        (**self).fill_secret(dest)
    }
}

/// [`SecretRng`] backed by the operating system CSPRNG. It takes no seed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OsSecretRng;

impl SecretRng for OsSecretRng {
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError> {
        getrandom::fill(dest).map_err(|_| SecretRngError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_stay_in_unit_interval() {
        let mut rng = SplitMixRng::with_seed(7);
        for _ in 0..10_000 {
            let fraction = rng.next_fraction();
            assert!((0.0..1.0).contains(&fraction));
        }
    }

    #[test]
    fn one_seed_gives_one_sequence() {
        let mut first = SplitMixRng::with_seed(42);
        let mut second = SplitMixRng::with_seed(42);
        let a: Vec<u64> = (0..8).map(|_| first.next_u64()).collect();
        let b: Vec<u64> = (0..8).map(|_| second.next_u64()).collect();
        assert_eq!(a, b);
        let mut other = SplitMixRng::with_seed(43);
        assert_ne!(a[0], other.next_u64());
    }

    #[test]
    fn os_secret_rng_fills_distinct_secrets() {
        let rng = OsSecretRng;
        let mut first = [0_u8; 32];
        let mut second = [0_u8; 32];
        assert_eq!(rng.fill_secret(&mut first), Ok(()));
        assert_eq!(Arc::new(rng).fill_secret(&mut second), Ok(()));
        assert_ne!(first, second);
    }
}
