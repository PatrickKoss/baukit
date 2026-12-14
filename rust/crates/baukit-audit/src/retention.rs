#[cfg(any(feature = "postgres", feature = "test-support"))]
use std::num::NonZeroU32;

use jiff::{SignedDuration, Timestamp};

use crate::{AuditError, DataClass};

const DAY_SECONDS: i64 = 24 * 60 * 60;
const DEFAULT_SECURITY_DAYS: i64 = 400;
const DEFAULT_PRIVACY_DAYS: i64 = 3 * 365;
const DEFAULT_ADMINISTRATION_DAYS: i64 = 400;

/// How long entries of each [`DataClass`] keep their payload and their row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    security: SignedDuration,
    privacy: SignedDuration,
    administration: SignedDuration,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            security: days(DEFAULT_SECURITY_DAYS),
            privacy: days(DEFAULT_PRIVACY_DAYS),
            administration: days(DEFAULT_ADMINISTRATION_DAYS),
        }
    }
}

const fn days(count: i64) -> SignedDuration {
    SignedDuration::from_secs(count.saturating_mul(DAY_SECONDS))
}

impl RetentionPolicy {
    /// Sets the retention of one class in whole days.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidInput`] when `count` is not positive.
    pub const fn with_days(mut self, class: DataClass, count: i64) -> Result<Self, AuditError> {
        if count <= 0 {
            return Err(AuditError::InvalidInput(
                "retention must be at least one day",
            ));
        }
        let period = days(count);
        match class {
            DataClass::Security => self.security = period,
            DataClass::Privacy => self.privacy = period,
            DataClass::Administration => self.administration = period,
        }
        Ok(self)
    }

    #[must_use]
    pub const fn period(&self, class: DataClass) -> SignedDuration {
        match class {
            DataClass::Security => self.security,
            DataClass::Privacy => self.privacy,
            DataClass::Administration => self.administration,
        }
    }

    /// Entries of `class` that occurred before the returned instant have expired at `now`.
    #[must_use]
    pub fn cutoff(&self, class: DataClass, now: Timestamp) -> Timestamp {
        now.saturating_sub(self.period(class))
            .unwrap_or(Timestamp::MIN)
    }
}

/// What retention changed for a tenant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionOutcome {
    pub redacted: u64,
    pub deleted: u64,
    pub anchor_seq: u64,
    /// Whether another batch may find more expired rows.
    pub more: bool,
}

#[cfg(any(feature = "postgres", feature = "test-support"))]
impl RetentionOutcome {
    pub(crate) fn of_batch(
        redacted: u64,
        deleted: u64,
        anchor_seq: u64,
        limit: NonZeroU32,
    ) -> Self {
        let limit = u64::from(limit.get());
        Self {
            redacted,
            deleted,
            anchor_seq,
            more: redacted >= limit || deleted >= limit,
        }
    }
}
