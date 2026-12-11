use std::sync::{Mutex, PoisonError};

use baukit_core::rng::{Rng as _, SecretRng, SecretRngError, SplitMixRng};

/// Seeded [`SecretRng`] that makes token and link-secret tests repeatable.
///
/// It is predictable by design, so it lives only here, behind the
/// `test-support` feature. Production code gets
/// [`baukit_core::rng::OsSecretRng`].
#[derive(Debug)]
pub struct SeededSecretRng {
    inner: Mutex<SplitMixRng>,
}

impl SeededSecretRng {
    /// Seeds the generator with a fixed value.
    #[must_use]
    pub const fn with_seed(seed: u64) -> Self {
        Self {
            inner: Mutex::new(SplitMixRng::with_seed(seed)),
        }
    }
}

impl SecretRng for SeededSecretRng {
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError> {
        let mut rng = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for chunk in dest.chunks_mut(size_of::<u64>()) {
            let bytes = rng.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_seed_gives_one_secret() {
        let mut first = [0_u8; 37];
        let mut second = [0_u8; 37];
        SeededSecretRng::with_seed(3)
            .fill_secret(&mut first)
            .unwrap();
        SeededSecretRng::with_seed(3)
            .fill_secret(&mut second)
            .unwrap();
        assert_eq!(first, second);
        SeededSecretRng::with_seed(4)
            .fill_secret(&mut second)
            .unwrap();
        assert_ne!(first, second);
    }
}
