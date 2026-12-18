//! Startup connects with backoff and the degraded fallback.

use std::{error::Error, io, sync::Arc, time::Duration};

use baukit_resilience::startup::{
    RetryAttempt, StartupConnected, StartupError, retry_within_reporting,
};
use redis::{ErrorKind, RedisError, ServerErrorKind};

use super::{DEPENDENCY, RedisConnectionSettings, RedisRateLimitStore, link::Link};
use crate::{RateLimitOptions, RateLimitStoreError};

impl RedisRateLimitStore {
    /// Connects like [`Self::connect`], retrying transient failures within `budget`.
    ///
    /// Retries I/O errors (refused, DNS, timeouts, dropped connections),
    /// `LOADING`, `TRYAGAIN`, `MASTERDOWN`, `CLUSTERDOWN`, and Sentinel answers
    /// without a usable master. Authentication errors, URL errors
    /// and a server certificate the client refuses fail at once.
    ///
    /// # Errors
    ///
    /// [`StartupError::Permanent`] for a non-transient error and
    /// [`StartupError::BudgetExhausted`] when Redis stays unreachable.
    pub async fn connect_with_backoff(
        settings: impl Into<RedisConnectionSettings>,
        budget: Duration,
    ) -> Result<Self, StartupError<RateLimitStoreError>> {
        let settings = settings.into();
        retry_within_reporting(
            DEPENDENCY,
            budget,
            is_transient,
            log_retry,
            log_connected,
            || Link::connect(&settings),
        )
        .await
        .map(Self::from_link)
    }

    /// Like [`Self::connect_with_backoff`], but returns a degraded store when
    /// the budget runs out.
    ///
    /// The degraded store fails every decision with [`RateLimitStoreError`],
    /// so the rate-limit layer applies its fail mode, and a background task
    /// keeps connecting with backoff (500 ms up to 30 s) until Redis answers.
    /// Every attempt uses the current credentials and CA file.
    ///
    /// # Errors
    ///
    /// [`StartupError::Permanent`] for a non-transient error.
    pub async fn connect_or_degraded(
        settings: impl Into<RedisConnectionSettings>,
        budget: Duration,
    ) -> Result<Self, StartupError<RateLimitStoreError>> {
        let settings = settings.into();
        match Self::connect_with_backoff(settings.clone(), budget).await {
            Err(error) if error.is_budget_exhausted() => {
                tracing::error!(
                    dependency = DEPENDENCY,
                    error = %error,
                    "starting with a degraded rate-limit store"
                );
                Ok(Self::from_link(Link::degraded(settings)))
            }
            result => result,
        }
    }

    /// Connects with [`Self::connect_or_degraded`] only when at least one
    /// request-limit scope is enabled.
    ///
    /// Fully disabled request limiting returns `None` without parsing the Redis
    /// URL or opening a connection. The store uses
    /// [`RateLimitOptions::redis_key_namespace`] as its key namespace.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::connect_or_degraded`], and an invalid namespace
    /// as [`StartupError::Permanent`].
    pub async fn connect_if_enabled(
        options: &RateLimitOptions,
        startup_budget: Duration,
    ) -> Result<Option<Self>, StartupError<RateLimitStoreError>> {
        if !options.is_enabled() {
            return Ok(None);
        }
        Self::connect_or_degraded(options.redis_connection_settings(), startup_budget)
            .await?
            .with_key_namespace(options.redis_key_namespace())
            .map(Some)
            .map_err(StartupError::Permanent)
    }
}

fn log_retry(retry: &RetryAttempt<'_, RateLimitStoreError>) {
    let delay_ms = u64::try_from(retry.delay.as_millis()).unwrap_or(u64::MAX);
    let elapsed_ms = u64::try_from(retry.elapsed.as_millis()).unwrap_or(u64::MAX);
    if retry.within_grace() {
        tracing::debug!(
            dependency = retry.dependency,
            attempt = retry.attempt,
            delay_ms,
            elapsed_ms,
            error = %retry.error,
            "dependency unavailable at startup, retrying"
        );
    } else {
        tracing::warn!(
            dependency = retry.dependency,
            attempt = retry.attempt,
            delay_ms,
            elapsed_ms,
            error = %retry.error,
            "dependency unavailable at startup, retrying"
        );
    }
}

fn log_connected(connected: &StartupConnected) {
    tracing::info!(
        dependency = connected.dependency,
        attempts = connected.attempts,
        elapsed_s = connected.elapsed.as_secs_f64(),
        "connected after {} attempts in {:.2} s",
        connected.attempts,
        connected.elapsed.as_secs_f64()
    );
}

/// Returns `true` when a Redis connect error may clear up by waiting.
pub(crate) fn is_transient(error: &RateLimitStoreError) -> bool {
    error
        .source
        .downcast_ref::<RedisError>()
        .is_some_and(is_transient_redis)
}

fn is_transient_redis(error: &RedisError) -> bool {
    !is_refused_certificate(error) && is_transient_kind(error)
}

/// Returns `true` when the TLS handshake failed on the server certificate.
///
/// The `redis` crate reports it as an I/O error and keeps the cause behind an `Arc`.
fn is_refused_certificate(error: &RedisError) -> bool {
    error
        .source()
        .and_then(|source| source.downcast_ref::<Arc<dyn Error + Send + Sync>>())
        .and_then(|source| source.downcast_ref::<io::Error>())
        .and_then(io::Error::get_ref)
        .and_then(|source| source.downcast_ref::<rustls::Error>())
        .is_some_and(|error| matches!(error, rustls::Error::InvalidCertificate(_)))
}

fn is_transient_kind(error: &RedisError) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Io
            | ErrorKind::MasterNameNotFoundBySentinel
            | ErrorKind::NoValidReplicasFoundBySentinel
            | ErrorKind::ClusterConnectionNotFound
            | ErrorKind::Server(
                ServerErrorKind::BusyLoading
                    | ServerErrorKind::TryAgain
                    | ServerErrorKind::MasterDown
                    | ServerErrorKind::ClusterDown
            )
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod log_tests;
