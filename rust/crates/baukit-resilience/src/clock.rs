//! The clock port, shared with every Baukit crate through `baukit-core`.

pub use baukit_core::clock::{Clock, SystemClock};

#[cfg(feature = "test-support")]
pub use manual::ManualClock;

#[cfg(feature = "test-support")]
mod manual {
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use jiff::{SignedDuration, Timestamp};

    use super::Clock;

    /// [`Clock`] that only moves when a test advances it.
    ///
    /// Wall time starts at [`Timestamp::UNIX_EPOCH`] unless given and moves
    /// with the monotonic time.
    #[derive(Debug)]
    pub struct ManualClock {
        state: Mutex<(Instant, Timestamp)>,
    }

    impl ManualClock {
        /// Starts the clock at the current instant.
        #[must_use]
        pub fn new() -> Self {
            Self::starting_at(baukit_core::clock::SystemClock.instant())
        }

        /// Starts the clock at `start`.
        #[must_use]
        pub fn starting_at(start: Instant) -> Self {
            Self::starting_at_wall(start, Timestamp::UNIX_EPOCH)
        }

        /// Starts the clock at the monotonic `start` and the wall time `wall`.
        #[must_use]
        pub fn starting_at_wall(start: Instant, wall: Timestamp) -> Self {
            Self {
                state: Mutex::new((start, wall)),
            }
        }

        /// Moves the clock forward by `by`. Saturates instead of overflowing.
        pub fn advance(&self, by: Duration) {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(next) = state.0.checked_add(by) {
                state.0 = next;
            }
            let wall_step = SignedDuration::try_from(by).unwrap_or(SignedDuration::MAX);
            state.1 = state.1.checked_add(wall_step).unwrap_or(Timestamp::MAX);
        }
    }

    impl Default for ManualClock {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Timestamp {
            self.state.lock().unwrap_or_else(PoisonError::into_inner).1
        }

        fn instant(&self) -> Instant {
            self.state.lock().unwrap_or_else(PoisonError::into_inner).0
        }
    }
}
