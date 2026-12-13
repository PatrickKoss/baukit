use std::time::Duration;

use thiserror::Error;

const SECONDS_PER_HOUR: u64 = 60 * 60;
const SECONDS_PER_DAY: u64 = 24 * SECONDS_PER_HOUR;

/// Age of the active key at which the loop makes the next one.
pub const ROTATE_AFTER: Duration = Duration::from_secs(90 * SECONDS_PER_DAY);
/// How often an instance reads the key table.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// How long a new key stays prepared before it seals rows.
pub const ACTIVATION_WAIT: Duration = Duration::from_secs(5 * 60);
/// How long a replaced key stays, at least.
pub const RETIREMENT: Duration = Duration::from_secs(SECONDS_PER_DAY);

/// When each step of a rotation is due.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RotationSchedule {
    /// Age of the active key at which the loop makes the next one. With `None` the ring rotates only
    /// on request, and the loop exports no age for it.
    pub rotate_after: Option<Duration>,
    /// How often an instance reads the key table and runs a pass.
    pub refresh_interval: Duration,
    /// How long a new key stays prepared. At least [`RotationSchedule::refresh_interval`], so that
    /// the other instances know the key before it seals a row.
    pub activation_wait: Duration,
    /// How long a replaced key stays, at least.
    pub retirement: Duration,
}

impl Default for RotationSchedule {
    fn default() -> Self {
        Self {
            rotate_after: Some(ROTATE_AFTER),
            refresh_interval: REFRESH_INTERVAL,
            activation_wait: ACTIVATION_WAIT,
            retirement: RETIREMENT,
        }
    }
}

/// A [`RotationSchedule`] that cannot work.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum ScheduleError {
    /// The refresh interval or the age for a rotation is zero.
    #[error("the refresh interval and the age for a rotation must be greater than zero")]
    Zero,
    /// A key would become active before every instance had a chance to read it.
    #[error("the wait before activation must not be shorter than the refresh interval")]
    ActivatesBeforeRefresh,
}

impl RotationSchedule {
    /// Checks that the values fit together.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::Zero`] for a zero refresh interval or rotation age, and
    /// [`ScheduleError::ActivatesBeforeRefresh`] when the wait before activation is shorter than
    /// one refresh.
    pub const fn validate(&self) -> Result<(), ScheduleError> {
        let rotates_at_once = matches!(self.rotate_after, Some(after) if after.is_zero());
        if self.refresh_interval.is_zero() || rotates_at_once {
            return Err(ScheduleError::Zero);
        }
        if self.activation_wait.as_nanos() < self.refresh_interval.as_nanos() {
            return Err(ScheduleError::ActivatesBeforeRefresh);
        }
        Ok(())
    }
}
