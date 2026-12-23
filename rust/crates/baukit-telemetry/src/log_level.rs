//! Runtime log-level overrides that revert on their own.
//!
//! [`LogLevelControl`] wraps the process filter in a reload layer. [`LogLevelControl::raise`]
//! adds directives on top of the configured filter for a bounded time, then a Tokio task puts the
//! configured filter back. A second `raise` replaces the first and restarts the timer.

use std::{
    str::FromStr as _,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::task::AbortHandle;
use tracing::Instrument as _;
use tracing_subscriber::{EnvFilter, Registry, filter::Directive, reload};

use crate::log_filter::{RMCP_TARGET, cap_libraries, is_target_or_module};

/// Longest directive string [`LogLevelControl::raise`] accepts, in bytes.
pub const MAX_LOG_FILTER_BYTES: usize = 256;
/// Override lifetime when the caller names none.
pub const DEFAULT_LOG_LEVEL_TTL: Duration = Duration::from_secs(300);
/// Longest override lifetime [`LogLevelControl::raise`] accepts.
pub const MAX_LOG_LEVEL_TTL: Duration = Duration::from_secs(3600);

/// The reload layer [`LogLevelControl`] drives, for a subscriber built on [`Registry`].
pub type ReloadableFilter = reload::Layer<EnvFilter, Registry>;

/// Why a log-level override was refused or could not be applied.
#[derive(Debug, thiserror::Error)]
pub enum LogLevelError {
    /// The directive string was empty.
    #[error("filter must not be empty")]
    Empty,
    /// The directive string exceeded [`MAX_LOG_FILTER_BYTES`].
    #[error("filter must be at most {MAX_LOG_FILTER_BYTES} bytes")]
    TooLong,
    /// A directive did not parse.
    #[error("invalid filter directive `{0}`")]
    InvalidDirective(String),
    /// A directive named the `rmcp` target, whose `trace` output carries tool arguments.
    #[error("the rmcp target cannot be raised")]
    RmcpTarget,
    /// The lifetime was zero or above [`MAX_LOG_LEVEL_TTL`].
    #[error("ttl must be between 1 and {} seconds", MAX_LOG_LEVEL_TTL.as_secs())]
    Ttl,
    /// No Tokio runtime was running to schedule the revert.
    #[error("no Tokio runtime is available to schedule the revert")]
    NoRuntime,
    /// The subscriber holding the reload layer is gone.
    #[error("the log filter could not be reloaded: {0}")]
    Reload(String),
}

/// Raises and reverts the process log filter at runtime.
#[derive(Clone)]
pub struct LogLevelControl {
    inner: Arc<Inner>,
}

struct Inner {
    handle: reload::Handle<EnvFilter, Registry>,
    base: String,
    pending_revert: Mutex<Option<AbortHandle>>,
}

impl LogLevelControl {
    /// Builds the reload layer for `base` directives and the control that drives it.
    ///
    /// # Errors
    ///
    /// [`LogLevelError::InvalidDirective`] when `base` does not parse.
    pub fn reloadable(base: &str) -> Result<(ReloadableFilter, Self), LogLevelError> {
        let filter = EnvFilter::try_new(base)
            .map_err(|_| LogLevelError::InvalidDirective(base.to_owned()))?;
        let (layer, handle) = reload::Layer::new(filter);
        let control = Self {
            inner: Arc::new(Inner {
                handle,
                base: base.to_owned(),
                pending_revert: Mutex::new(None),
            }),
        };
        Ok((layer, control))
    }

    /// The configured directives every override sits on top of.
    #[must_use]
    pub fn base_filter(&self) -> &str {
        &self.inner.base
    }

    /// Adds `directives` to the configured filter until `ttl` has passed.
    ///
    /// Libraries that log hosts or addresses keep their caps unless `directives` name them.
    /// Replaces any override still active. Must run inside a Tokio runtime.
    ///
    /// # Errors
    ///
    /// Fails for invalid directives or lifetimes, outside a runtime, or when the subscriber is gone.
    pub fn raise(&self, directives: &str, ttl: Duration) -> Result<(), LogLevelError> {
        let directives = validate_override(directives, ttl)?;
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| LogLevelError::NoRuntime)?;
        let filter = EnvFilter::try_new(self.combined(directives))
            .map_err(|_| LogLevelError::InvalidDirective(directives.to_owned()))?;
        let mut pending = self
            .inner
            .pending_revert
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(previous) = pending.take() {
            previous.abort();
        }
        self.reload(filter)?;
        let control = self.clone();
        let revert = async move {
            tokio::time::sleep(ttl).await;
            match control.restore_base() {
                Ok(()) => tracing::info!(filter = %control.inner.base, "log level reverted"),
                Err(error) => tracing::error!(error = %error, "log level revert failed"),
            }
        };
        *pending = Some(runtime.spawn(revert.in_current_span()).abort_handle());
        Ok(())
    }

    /// Checks `directives` and `ttl` the way [`Self::raise`] does, without changing the filter.
    ///
    /// # Errors
    ///
    /// The validation errors [`Self::raise`] returns.
    pub fn validate(&self, directives: &str, ttl: Duration) -> Result<(), LogLevelError> {
        let directives = validate_override(directives, ttl)?;
        EnvFilter::try_new(self.combined(directives))
            .map(drop)
            .map_err(|_| LogLevelError::InvalidDirective(directives.to_owned()))
    }

    fn combined(&self, directives: &str) -> String {
        cap_libraries(&format!("{},{directives}", self.inner.base))
    }

    fn restore_base(&self) -> Result<(), LogLevelError> {
        let filter = EnvFilter::try_new(&self.inner.base)
            .map_err(|_| LogLevelError::InvalidDirective(self.inner.base.clone()))?;
        self.reload(filter)
    }

    fn reload(&self, filter: EnvFilter) -> Result<(), LogLevelError> {
        self.inner
            .handle
            .reload(filter)
            .map_err(|error| LogLevelError::Reload(error.to_string()))
    }
}

fn validate_override(directives: &str, ttl: Duration) -> Result<&str, LogLevelError> {
    let directives = validate_directives(directives)?;
    if ttl.is_zero() || ttl > MAX_LOG_LEVEL_TTL {
        return Err(LogLevelError::Ttl);
    }
    Ok(directives)
}

fn validate_directives(directives: &str) -> Result<&str, LogLevelError> {
    let directives = directives.trim();
    if directives.is_empty() {
        return Err(LogLevelError::Empty);
    }
    if directives.len() > MAX_LOG_FILTER_BYTES {
        return Err(LogLevelError::TooLong);
    }
    for part in directives.split(',').map(str::trim) {
        if part.is_empty() {
            return Err(LogLevelError::InvalidDirective(part.to_owned()));
        }
        let directive = Directive::from_str(part)
            .map_err(|_| LogLevelError::InvalidDirective(part.to_owned()))?;
        if names_rmcp(&directive.to_string()) {
            return Err(LogLevelError::RmcpTarget);
        }
    }
    Ok(directives)
}

fn names_rmcp(directive: &str) -> bool {
    let target = directive.split(['=', '[']).next().unwrap_or(directive);
    is_target_or_module(target, RMCP_TARGET)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_rejects_empty_long_invalid_and_rmcp_directives() {
        assert!(matches!(
            validate_directives("  "),
            Err(LogLevelError::Empty)
        ));
        let long = format!("a={}", "d".repeat(MAX_LOG_FILTER_BYTES));
        assert!(matches!(
            validate_directives(&long),
            Err(LogLevelError::TooLong)
        ));
        assert!(matches!(
            validate_directives("orders=loud"),
            Err(LogLevelError::InvalidDirective(_))
        ));
        assert!(matches!(
            validate_directives("orders=debug,,billing=debug"),
            Err(LogLevelError::InvalidDirective(_))
        ));
        assert!(matches!(
            validate_directives("rmcp=trace"),
            Err(LogLevelError::RmcpTarget)
        ));
        assert!(matches!(
            validate_directives("rmcp::service=debug"),
            Err(LogLevelError::RmcpTarget)
        ));
        assert!(validate_directives("rmcp_other=debug").is_ok());
        assert_eq!(
            validate_directives(" orders=debug,billing::db=trace ").ok(),
            Some("orders=debug,billing::db=trace")
        );
    }

    #[test]
    fn raise_rejects_out_of_range_lifetimes_and_missing_runtime() {
        let Ok((_layer, control)) = LogLevelControl::reloadable("info") else {
            panic!("info is a valid filter");
        };
        assert!(matches!(
            control.raise("orders=debug", Duration::ZERO),
            Err(LogLevelError::Ttl)
        ));
        assert!(matches!(
            control.raise("orders=debug", MAX_LOG_LEVEL_TTL + Duration::from_secs(1)),
            Err(LogLevelError::Ttl)
        ));
        assert!(matches!(
            control.raise("orders=debug", DEFAULT_LOG_LEVEL_TTL),
            Err(LogLevelError::NoRuntime)
        ));
        assert_eq!(control.base_filter(), "info");
    }

    #[test]
    fn validate_checks_without_a_runtime_and_without_reloading() {
        let Ok((_layer, control)) = LogLevelControl::reloadable("info") else {
            panic!("info is a valid filter");
        };
        assert!(
            control
                .validate("orders=debug", DEFAULT_LOG_LEVEL_TTL)
                .is_ok()
        );
        assert!(matches!(
            control.validate("orders=loud", DEFAULT_LOG_LEVEL_TTL),
            Err(LogLevelError::InvalidDirective(_))
        ));
        assert!(matches!(
            control.validate("orders=debug", Duration::ZERO),
            Err(LogLevelError::Ttl)
        ));
        assert!(matches!(
            control.validate("rmcp=trace", DEFAULT_LOG_LEVEL_TTL),
            Err(LogLevelError::RmcpTarget)
        ));
    }

    #[tokio::test]
    async fn a_raised_global_level_keeps_the_library_caps_unless_it_names_the_library() {
        use tracing::{Level, enabled};
        use tracing_subscriber::layer::SubscriberExt as _;

        let Ok((layer, control)) = LogLevelControl::reloadable("info") else {
            panic!("info is a valid filter");
        };
        let _guard = crate::capture::capture_default(tracing_subscriber::registry().with(layer));
        for (raised, hyper_util) in [("trace", false), ("trace,hyper_util=trace", true)] {
            assert!(control.raise(raised, DEFAULT_LOG_LEVEL_TTL).is_ok());
            assert!(enabled!(target: "orders", Level::DEBUG));
            assert!(!enabled!(target: "rmcp", Level::TRACE));
            assert!(!enabled!(target: "reqwest::connect", Level::DEBUG));
            assert_eq!(
                enabled!(target: "hyper_util::client", Level::DEBUG),
                hyper_util
            );
        }
    }

    #[test]
    fn an_invalid_base_filter_is_refused() {
        assert!(LogLevelControl::reloadable("orders=loud").is_err());
    }
}
