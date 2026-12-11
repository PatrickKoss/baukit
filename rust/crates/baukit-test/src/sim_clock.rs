use std::time::Instant;

use baukit_core::clock::Clock;
use jiff::{SignedDuration, Timestamp};

const SEEDED_EPOCH_START_SECONDS: i64 = 1_577_836_800;
const SEEDED_EPOCH_SPAN_SECONDS: u64 = 20 * 365 * 24 * 60 * 60;

/// [`Clock`] driven by tokio's clock, for tests and simulations.
///
/// Monotonic time is [`tokio::time::Instant::now`], so a test under
/// `#[tokio::test(start_paused = true)]` moves it with `tokio::time::advance`
/// or by sleeping. Wall time is a fixed epoch plus the tokio time elapsed
/// since the clock was built, so both move together.
#[derive(Clone, Copy, Debug)]
pub struct SimClock {
    epoch: Timestamp,
    origin: tokio::time::Instant,
}

impl SimClock {
    /// Starts wall time at `epoch`.
    #[must_use]
    pub fn starting_at(epoch: Timestamp) -> Self {
        Self {
            epoch,
            origin: tokio::time::Instant::now(),
        }
    }

    /// Starts wall time at an epoch between 2020 and 2040 derived from `seed`.
    #[must_use]
    pub fn from_seed(seed: u64) -> Self {
        let offset = i64::try_from(seed % SEEDED_EPOCH_SPAN_SECONDS).unwrap_or(0);
        let epoch = Timestamp::from_second(SEEDED_EPOCH_START_SECONDS.saturating_add(offset))
            .unwrap_or(Timestamp::UNIX_EPOCH);
        Self::starting_at(epoch)
    }

    /// Returns the wall time this clock started at.
    #[must_use]
    pub const fn epoch(&self) -> Timestamp {
        self.epoch
    }
}

impl Clock for SimClock {
    fn now(&self) -> Timestamp {
        let elapsed =
            SignedDuration::try_from(self.origin.elapsed()).unwrap_or(SignedDuration::MAX);
        self.epoch.checked_add(elapsed).unwrap_or(Timestamp::MAX)
    }

    fn instant(&self) -> Instant {
        tokio::time::Instant::now().into_std()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn wall_and_monotonic_time_follow_paused_tokio_time() {
        let clock = SimClock::from_seed(7);
        let wall = clock.now();
        let instant = clock.instant();
        assert_eq!(wall, clock.epoch());

        tokio::time::advance(Duration::from_secs(90)).await;

        assert_eq!(clock.now(), wall + SignedDuration::from_secs(90));
        assert_eq!(clock.instant() - instant, Duration::from_secs(90));
    }

    #[test]
    fn one_seed_gives_one_epoch() {
        assert_eq!(
            SimClock::from_seed(11).epoch(),
            SimClock::from_seed(11).epoch()
        );
        assert_ne!(
            SimClock::from_seed(11).epoch(),
            SimClock::from_seed(12).epoch()
        );
        let seconds = SimClock::from_seed(u64::MAX).epoch().as_second();
        let year_2020 = 1_577_836_800;
        let year_2041 = 2_240_524_800;
        assert!((year_2020..year_2041).contains(&seconds));
    }
}
