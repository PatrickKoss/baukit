//! Log lines for failed verifications that a flood of requests cannot multiply.

use std::{
    mem::{Discriminant, discriminant},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use baukit_core::clock::{Clock as _, SystemClock};

use crate::VerificationError;

/// Time between two lines about the same cause.
const LINE_INTERVAL: Duration = Duration::from_secs(60);

/// Lets one line per cause through in every [`LINE_INTERVAL`]. It remembers every
/// cause, so `K` must have few values.
pub(crate) struct LineLimit<K> {
    last: Mutex<Vec<(K, Instant)>>,
}

impl<K: PartialEq> LineLimit<K> {
    pub(crate) const fn new() -> Self {
        Self {
            last: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn allows(&self, cause: K) -> bool {
        self.allows_at(cause, SystemClock.instant())
    }

    fn allows_at(&self, cause: K, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((_, logged_at)) = last.iter_mut().find(|(logged, _)| *logged == cause) else {
            last.push((cause, now));
            return true;
        };
        let due = now.saturating_duration_since(*logged_at) >= LINE_INTERVAL;
        if due {
            *logged_at = now;
        }
        due
    }
}

/// Logs failed verifications of one transport.
///
/// Every failure gets a debug line. A cause for which
/// [`VerificationError::is_unavailable`] or [`VerificationError::is_misconfigured`]
/// is true gets an error line at most once per minute instead, so a flood of
/// requests during an outage writes one line. The errors of a JWKS fetch stay at
/// debug, because [`OidcVerifier`](crate::OidcVerifier) logs their cause once per
/// fetch. No line contains the token.
pub struct VerificationFailureLog {
    lines: LineLimit<Discriminant<VerificationError>>,
}

impl VerificationFailureLog {
    /// A log that has written no line yet. Share one between all requests.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lines: LineLimit::new(),
        }
    }

    /// Logs why one request could not be verified.
    pub fn record(&self, error: &VerificationError) {
        if !error.is_unavailable() && !error.is_misconfigured() {
            tracing::debug!(error = %error, "bearer authentication failed");
        } else if !is_logged_by_the_fetch(error) && self.lines.allows(discriminant(error)) {
            tracing::error!(error = %error, "identity verification infrastructure failed");
        } else {
            tracing::debug!(error = %error, "identity verification infrastructure failed");
        }
    }
}

impl Default for VerificationFailureLog {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for VerificationFailureLog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VerificationFailureLog")
            .finish_non_exhaustive()
    }
}

const fn is_logged_by_the_fetch(error: &VerificationError) -> bool {
    matches!(
        error,
        VerificationError::JwksTimeout
            | VerificationError::JwksRequest(_)
            | VerificationError::JwksStatus(_)
            | VerificationError::InvalidJwksDocument(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cause_gets_one_line_per_interval() {
        let limit = LineLimit::new();
        let start = SystemClock.instant();
        assert!(limit.allows_at("store", start));
        assert!(limit.allows_at("clock", start));
        let early = start + LINE_INTERVAL - Duration::from_secs(1);
        assert!(!limit.allows_at("store", early));
        assert!(limit.allows_at("store", start + LINE_INTERVAL));
        assert!(!limit.allows_at("store", start + LINE_INTERVAL));
    }
}
