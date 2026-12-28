//! Bounded connect retries for process startup.
//!
//! A process that starts while a dependency is still coming up waits with
//! jittered backoff inside a startup budget instead of exiting on the first
//! failed connect. Needs the `startup` feature.

use std::{error::Error, fmt, future::Future, time::Duration};

use baukit_core::error_text::error_without_values;

use crate::{Backoff, SplitMixRng};
use tokio::time::Instant;

/// Delay bound of the first retry in [`retry_within`].
pub const RETRY_INITIAL: Duration = Duration::from_millis(250);
/// Upper bound of every retry delay in [`retry_within`].
pub const RETRY_MAX: Duration = Duration::from_secs(5);
/// Time after the first attempt during which a failed attempt is expected startup noise.
///
/// A new pod often dials a dependency before its NetworkPolicy is in effect
/// and gets refused for well under a second. Callers log attempts that fail
/// inside this window at DEBUG and later ones at WARN; see [`RetryAttempt::within_grace`].
pub const STARTUP_GRACE: Duration = Duration::from_secs(2);

/// One failed transient attempt, handed to the `on_retry` callback of [`retry_within`].
#[derive(Debug)]
pub struct RetryAttempt<'a, E> {
    /// Dependency name passed to [`retry_within`].
    pub dependency: &'static str,
    /// One-based number of the attempt that failed.
    pub attempt: u32,
    /// Sleep before the next attempt.
    pub delay: Duration,
    /// The error of the failed attempt.
    pub error: &'a E,
    /// Time from the start of the first attempt until this attempt failed.
    pub elapsed: Duration,
}

impl<E> RetryAttempt<'_, E> {
    /// Returns `true` when the attempt failed inside [`STARTUP_GRACE`].
    ///
    /// Log such an attempt at DEBUG and every later one at WARN.
    #[must_use]
    pub fn within_grace(&self) -> bool {
        self.elapsed < STARTUP_GRACE
    }
}

/// A success after at least one failed attempt, handed to the `on_connected`
/// callback of [`retry_within_reporting`]. Log it once at INFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupConnected {
    /// Dependency name passed to [`retry_within_reporting`].
    pub dependency: &'static str,
    /// Number of attempts made, the successful one included.
    pub attempts: u32,
    /// Time from the start of the first attempt until the success.
    pub elapsed: Duration,
}

impl<E: Error + 'static> RetryAttempt<'_, E> {
    /// The error and every source below it, for a log field.
    #[must_use]
    pub fn error_chain(&self) -> ErrorChain<'_> {
        ErrorChain(self.error)
    }
}

/// Displays an error followed by each of its sources, separated by `": "`, for a log.
///
/// It writes the text of [`error_without_values`], so a database error appears without the values of
/// a row when the feature `sqlx-postgres` of `baukit-core` is on.
#[derive(Debug, Clone, Copy)]
pub struct ErrorChain<'a>(pub &'a (dyn Error + 'static));

impl fmt::Display for ErrorChain<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&error_without_values(self.0))
    }
}

/// Why [`retry_within`] gave up.
#[derive(Debug)]
pub enum StartupError<E> {
    /// The error will not go away by waiting, such as bad credentials or an invalid URL.
    Permanent(E),
    /// Every attempt inside the budget failed with a transient error.
    BudgetExhausted {
        /// Dependency name passed to [`retry_within`].
        dependency: &'static str,
        /// The budget that ran out.
        budget: Duration,
        /// Number of attempts made.
        attempts: u32,
        /// The error of the first attempt, when more than one attempt ran.
        first: Option<Box<E>>,
        /// The error of the last attempt.
        last: E,
    },
}

impl<E> StartupError<E> {
    /// Returns the error of the last attempt.
    pub fn into_last(self) -> E {
        match self {
            Self::Permanent(error) | Self::BudgetExhausted { last: error, .. } => error,
        }
    }

    /// Returns `true` when the budget ran out on transient errors.
    #[must_use]
    pub const fn is_budget_exhausted(&self) -> bool {
        matches!(self, Self::BudgetExhausted { .. })
    }
}

impl<E: fmt::Display> fmt::Display for StartupError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Permanent(error) => write!(formatter, "startup connect failed: {error}"),
            Self::BudgetExhausted {
                dependency,
                budget,
                attempts,
                first,
                last,
            } => {
                write!(
                    formatter,
                    "{dependency} still unavailable after {attempts} attempts in {}s: {last}",
                    budget.as_secs()
                )?;
                match first {
                    Some(first) => write!(formatter, " (first error: {first})"),
                    None => Ok(()),
                }
            }
        }
    }
}

impl<E: Error + 'static> Error for StartupError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Permanent(error) | Self::BudgetExhausted { last: error, .. } => Some(error),
        }
    }
}

/// Runs `attempt` until it succeeds, fails permanently, or `budget` runs out.
///
/// Errors for which `is_transient` returns `false` end the loop at once.
/// Before each sleep `on_retry` gets the attempt, the delay and the error, so
/// the caller can log it; this crate does no I/O of its own.
/// Delays use [`Backoff`] with full jitter between 250 ms and 5 s. An attempt
/// that starts before the budget ends runs to completion, so the total can
/// exceed `budget` by one connect timeout.
///
/// # Errors
///
/// [`StartupError::Permanent`] for a non-transient error and
/// [`StartupError::BudgetExhausted`] with the first and the last error when the budget runs out.
pub async fn retry_within<T, E, F, Fut>(
    dependency: &'static str,
    budget: Duration,
    is_transient: impl Fn(&E) -> bool,
    on_retry: impl FnMut(&RetryAttempt<'_, E>),
    attempt: F,
) -> Result<T, StartupError<E>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    retry_within_reporting(dependency, budget, is_transient, on_retry, |_| {}, attempt).await
}

/// Like [`retry_within`], and calls `on_connected` once when an attempt
/// succeeds after at least one failed one.
///
/// # Errors
///
/// The errors of [`retry_within`].
pub async fn retry_within_reporting<T, E, F, Fut>(
    dependency: &'static str,
    budget: Duration,
    is_transient: impl Fn(&E) -> bool,
    mut on_retry: impl FnMut(&RetryAttempt<'_, E>),
    on_connected: impl FnOnce(&StartupConnected),
    mut attempt: F,
) -> Result<T, StartupError<E>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let started = Instant::now();
    let backoff = Backoff::new(RETRY_INITIAL, RETRY_MAX);
    let mut jitter = SplitMixRng::from_entropy();
    let deadline = Instant::now().checked_add(budget);
    let mut attempts = 0_u32;
    let mut first = None;
    loop {
        attempts = attempts.saturating_add(1);
        let error = match attempt().await {
            Ok(value) => {
                if attempts > 1 {
                    on_connected(&StartupConnected {
                        dependency,
                        attempts,
                        elapsed: started.elapsed(),
                    });
                }
                return Ok(value);
            }
            Err(error) if !is_transient(&error) => return Err(StartupError::Permanent(error)),
            Err(error) => error,
        };
        let remaining = deadline.map_or(Duration::MAX, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        if remaining.is_zero() {
            return Err(StartupError::BudgetExhausted {
                dependency,
                budget,
                attempts,
                first,
                last: error,
            });
        }
        let delay = backoff
            .next_delay(attempts.saturating_sub(1), &mut jitter)
            .min(remaining);
        on_retry(&RetryAttempt {
            dependency,
            attempt: attempts,
            delay,
            error: &error,
            elapsed: started.elapsed(),
        });
        if first.is_none() {
            first = Some(Box::new(error));
        }
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests;
