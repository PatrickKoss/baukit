#[cfg(any(feature = "postgres", feature = "test-support"))]
use std::num::NonZeroU32;

use jiff::{SignedDuration, Timestamp};

use crate::{AuditChain, AuditError, DataClass, expiry::billing_cutoff};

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

#[cfg(feature = "archive-job")]
impl RetentionPolicy {
    /// The shortest period that a setting can change.
    pub(crate) fn shortest(&self) -> SignedDuration {
        self.security
            .min(self.privacy)
            .min(self.consent)
            .min(self.administration)
    }
}

/// What retention changed for a tenant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionOutcome {
    pub redacted: u64,
    pub deleted: u64,
}

/// The place where the next batch of [`crate::AuditLog::retain_batch`] goes on. A pass begins at
/// [`Self::START`] and leads through every chain of the tenant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionCursor {
    pub chain: AuditChain,
    pub work: RetentionWork,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetentionWork {
    /// Redact expired payloads of the entries after `after_seq`.
    Redact { after_seq: u64 },
    /// Delete rows from the expired start of the chain.
    Delete,
}

/// What one batch changed, and where the next one goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionBatch {
    pub outcome: RetentionOutcome,
    /// `None` when every chain of the tenant is done.
    pub next: Option<RetentionCursor>,
}

impl RetentionCursor {
    pub const START: Self = Self::start_of(AuditChain::Main);

    const fn start_of(chain: AuditChain) -> Self {
        Self {
            chain,
            work: RetentionWork::Redact { after_seq: 0 },
        }
    }
}

impl Default for RetentionCursor {
    fn default() -> Self {
        Self::START
    }
}

#[cfg(any(feature = "postgres", feature = "test-support"))]
impl RetentionCursor {
    /// `redacted` holds the `seq` of each redacted entry in ascending order.
    pub(crate) fn after_redacting(self, redacted: &[u64], limit: NonZeroU32) -> RetentionBatch {
        let rows = count(redacted.len());
        let work = match redacted.last() {
            Some(last) if rows >= u64::from(limit.get()) => {
                RetentionWork::Redact { after_seq: *last }
            }
            _ => RetentionWork::Delete,
        };
        RetentionBatch {
            outcome: RetentionOutcome {
                redacted: rows,
                deleted: 0,
            },
            next: Some(Self { work, ..self }),
        }
    }

    pub(crate) fn after_deleting(self, deleted: u64, limit: NonZeroU32) -> RetentionBatch {
        let next = if deleted >= u64::from(limit.get()) {
            Some(self)
        } else {
            AuditChain::ALL
                .into_iter()
                .skip_while(|chain| *chain != self.chain)
                .nth(1)
                .map(Self::start_of)
        };
        RetentionBatch {
            outcome: RetentionOutcome {
                redacted: 0,
                deleted,
            },
            next,
        }
    }
}

#[cfg(any(feature = "postgres", feature = "test-support"))]
pub(crate) fn count(rows: usize) -> u64 {
    u64::try_from(rows).unwrap_or(u64::MAX)
}
