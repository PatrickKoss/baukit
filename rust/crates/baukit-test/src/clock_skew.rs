use std::{fmt::Display, time::Instant};

use baukit_core::clock::{Clock, SystemClock};
use jiff::{SignedDuration, Timestamp};

/// How far [`check_clock_skew`] moves the app clock from the database clock.
pub const CLOCK_SKEW: SignedDuration = SignedDuration::from_mins(1);

/// [`Clock`] of an app host whose wall time differs from the database server's.
///
/// Wall time is the system time plus [`Self::skew`]. A test database runs on the same host or in a
/// container on it, so its `now()` is the system time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SkewedClock {
    skew: SignedDuration,
}

impl SkewedClock {
    /// A clock that is `skew` ahead of the system time, or behind it for a negative `skew`.
    #[must_use]
    pub const fn new(skew: SignedDuration) -> Self {
        Self { skew }
    }

    /// The distance to the system time, negative when this clock is behind.
    #[must_use]
    pub const fn skew(&self) -> SignedDuration {
        self.skew
    }
}

impl Clock for SkewedClock {
    fn now(&self) -> Timestamp {
        SystemClock
            .now()
            .checked_add(self.skew)
            .unwrap_or(Timestamp::MAX)
    }

    fn instant(&self) -> Instant {
        SystemClock.instant()
    }
}

/// A repository test failed because the app clock and the database clock differ.
#[derive(Debug, thiserror::Error)]
#[error("clock skew of {skew} (app minus database): {message}")]
pub struct ClockSkewError {
    /// The app clock's distance to the database clock in the failed run.
    pub skew: SignedDuration,
    /// The error the test returned.
    pub message: String,
}

/// Runs `test` with the app clock [`CLOCK_SKEW`] behind the database clock, then ahead of it.
///
/// Give the clock to everything in the test that reads the time: the repository, the service and
/// the cutoffs the test computes. A repository that writes a time with SQL `now()` and compares it
/// with the app's time, or the other way round, then fails in one of the two runs. Each run must
/// find the rows it expects, so create a database per run or use rows the first run does not leave
/// behind.
///
/// # Errors
///
/// [`ClockSkewError`] with the skew of the first run whose `test` returned an error. A panic in
/// `test` passes through, so name [`SkewedClock::skew`] in the assertion message.
///
/// ```
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// use baukit_core::clock::Clock;
/// use baukit_test::{ClockSkewError, check_clock_skew};
///
/// check_clock_skew(async |clock| {
///     let written = clock.now();
///     if written > clock.now() {
///         return Err("the row is not due yet");
///     }
///     Ok(())
/// })
/// .await?;
/// # Ok::<(), ClockSkewError>(())
/// # }).unwrap();
/// ```
pub async fn check_clock_skew<E: Display>(
    mut test: impl AsyncFnMut(SkewedClock) -> Result<(), E>,
) -> Result<(), ClockSkewError> {
    for skew in [-CLOCK_SKEW, CLOCK_SKEW] {
        test(SkewedClock::new(skew))
            .await
            .map_err(|error| ClockSkewError {
                skew,
                message: error.to_string(),
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One queue row, as a repository with a database clock of its own keeps it.
    struct Row {
        run_after: Timestamp,
    }

    impl Row {
        fn due(&self, now: Timestamp) -> Result<(), &'static str> {
            if self.run_after <= now {
                Ok(())
            } else {
                Err("the requeued row is not due yet")
            }
        }
    }

    #[tokio::test]
    async fn a_row_due_at_the_database_time_fails_when_the_app_clock_is_behind() {
        let failure = check_clock_skew(async |clock| {
            let requeued = Row {
                run_after: SystemClock.now(),
            };
            requeued.due(clock.now())
        })
        .await
        .expect_err("the database wrote the time the app compares");
        assert_eq!(failure.skew, -CLOCK_SKEW);
        assert_eq!(failure.message, "the requeued row is not due yet");
    }

    #[tokio::test]
    async fn a_row_created_at_the_app_time_fails_when_the_app_clock_is_ahead() {
        let failure = check_clock_skew(async |clock| {
            let created = Row {
                run_after: clock.now(),
            };
            created.due(SystemClock.now())
        })
        .await
        .expect_err("the app wrote the time the database compares");
        assert_eq!(failure.skew, CLOCK_SKEW);
    }

    #[tokio::test]
    async fn one_clock_for_writes_and_reads_passes_both_runs() {
        let mut skews = Vec::new();
        check_clock_skew(async |clock| {
            skews.push(clock.skew());
            let requeued = Row {
                run_after: clock.now(),
            };
            requeued.due(clock.now())
        })
        .await
        .expect("one clock");
        assert_eq!(skews, [-CLOCK_SKEW, CLOCK_SKEW]);
    }
}
