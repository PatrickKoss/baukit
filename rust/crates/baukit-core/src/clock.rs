//! The clock port: one source for wall time and monotonic time.
//!
//! Domain code and services take a `C: Clock` instead of calling
//! `Timestamp::now`, `SystemTime::now` or `Instant::now`, so a test or a
//! simulation can drive time. [`SystemClock`] is the production adapter.
//! `baukit_test::clock::SimClock` is the test adapter; it follows tokio's
//! paused time.

use std::sync::Arc;
use std::time::Instant;

use jiff::Timestamp;

/// Source of the current wall time and monotonic time.
pub trait Clock: Send + Sync {
    /// Returns the current wall-clock time.
    fn now(&self) -> Timestamp;

    /// Returns the current monotonic instant, for deadlines and elapsed time.
    fn instant(&self) -> Instant;
}

/// [`Clock`] backed by the operating system clocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now(&self) -> Timestamp {
        (**self).now()
    }

    fn instant(&self) -> Instant {
        (**self).instant()
    }
}

impl<C: Clock + ?Sized> Clock for &C {
    fn now(&self) -> Timestamp {
        (**self).now()
    }

    fn instant(&self) -> Instant {
        (**self).instant()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_wall_time_matches_jiff() {
        let clock = SystemClock;
        let before = Timestamp::now();
        let wall = clock.now();
        let after = Timestamp::now();
        assert!(before <= wall && wall <= after);
    }

    #[test]
    fn system_clock_instants_do_not_go_back() {
        let clock = Arc::new(SystemClock);
        let first = clock.instant();
        let second = (&clock).instant();
        assert!(second >= first);
    }
}
