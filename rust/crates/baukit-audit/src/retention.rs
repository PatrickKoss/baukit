#[cfg(any(feature = "postgres", feature = "test-support"))]
use std::num::NonZeroU32;

use jiff::{SignedDuration, Timestamp};

use crate::{AuditError, DataClass, expiry::billing_cutoff};

const DAY_SECONDS: i64 = 24 * 60 * 60;
const DEFAULT_DAYS: i64 = 400;
/// Three years with a leap day.
const DEFAULT_CONSENT_DAYS: i64 = 3 * 365 + 1;

/// How long entries of each [`DataClass`] keep their payload and their row.
///
/// Security, privacy and administration entries stay 400 days by default. A consent entry stays 3 years
/// after the consent ends, and for as long as the consent is active. A billing entry stays 10 years after
/// the end of the calendar year it was written in, and no setting changes that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    security: SignedDuration,
    privacy: SignedDuration,
    consent: SignedDuration,
    administration: SignedDuration,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            security: days(DEFAULT_DAYS),
            privacy: days(DEFAULT_DAYS),
            consent: days(DEFAULT_CONSENT_DAYS),
            administration: days(DEFAULT_DAYS),
        }
    }
}

const fn days(count: i64) -> SignedDuration {
    SignedDuration::from_secs(count.saturating_mul(DAY_SECONDS))
}

impl RetentionPolicy {
    /// Sets the retention of one class in whole days. The days of [`DataClass::Consent`] count from the end
    /// of the consent.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidInput`] when `count` is not positive, and for [`DataClass::Billing`], whose
    /// period is fixed.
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
            DataClass::Consent => self.consent = period,
            DataClass::Administration => self.administration = period,
            DataClass::Billing => {
                return Err(AuditError::InvalidInput(
                    "the retention of billing entries is fixed",
                ));
            }
        }
        Ok(self)
    }

    /// An entry of `class` has expired at `now` when it was written before the returned instant. For
    /// [`DataClass::Consent`] the end of the consent counts instead.
    #[must_use]
    pub fn cutoff(&self, class: DataClass, now: Timestamp) -> Timestamp {
        let period = match class {
            DataClass::Security => self.security,
            DataClass::Privacy => self.privacy,
            DataClass::Consent => self.consent,
            DataClass::Administration => self.administration,
            DataClass::Billing => return billing_cutoff(now),
        };
        now.saturating_sub(period).unwrap_or(Timestamp::MIN)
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
