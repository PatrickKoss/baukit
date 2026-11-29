use std::time::Duration;

use serde::Deserialize;

use crate::{
    Secret, Validate, ValidationError, ValidationErrors, duration_seconds, require_non_zero,
    validation_result,
};

const DEFAULT_MAX_CONNECTIONS: u32 = 10;
const DEFAULT_MIN_CONNECTIONS: u32 = 1;
const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_STATEMENT_TIMEOUT: Duration = Duration::from_secs(29);
const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_IN_TRANSACTION_SESSION_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_MAX_LIFETIME: Duration = Duration::from_secs(30 * 60);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const LISTENER_MAX_CONNECTIONS: u32 = 1;

/// Plain database connection, pool, and session-timeout configuration.
///
/// Every duration deserializes from integer seconds.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// Database connection URL. Formatting the wrapper always redacts it.
    pub url: Secret<String>,
    /// Direct PostgreSQL URL for `LISTEN`, when `url` goes through a
    /// transaction-mode pooler such as PgBouncer. The pooler hands the
    /// listening server connection to other clients, so notifications get lost.
    /// `None` listens on `url`.
    pub listen_url: Option<Secret<String>>,
    /// Maximum number of connections in the pool.
    pub max_connections: u32,
    /// Minimum number of connections retained by the pool.
    pub min_connections: u32,
    /// Maximum time to wait for a pool connection.
    #[serde(with = "duration_seconds")]
    pub acquire_timeout: Duration,
    /// PostgreSQL `statement_timeout`. Must stay below `http.request_timeout`.
    #[serde(with = "duration_seconds")]
    pub statement_timeout: Duration,
    /// PostgreSQL `lock_timeout`.
    #[serde(with = "duration_seconds")]
    pub lock_timeout: Duration,
    /// PostgreSQL `idle_in_transaction_session_timeout`.
    #[serde(with = "duration_seconds")]
    pub idle_in_transaction_session_timeout: Duration,
    /// Maximum lifetime of a pooled connection before it is closed.
    #[serde(with = "duration_seconds")]
    pub max_lifetime: Duration,
    /// Time an idle pooled connection is kept before it is closed.
    #[serde(with = "duration_seconds")]
    pub idle_timeout: Duration,
}

impl DatabaseConfig {
    /// Returns the settings for a `LISTEN` pool: `listen_url` (or `url`), at
    /// most one pooled connection, and the same session timeouts.
    #[must_use]
    pub fn listener_config(&self) -> Self {
        Self {
            url: self.listen_url.clone().unwrap_or_else(|| self.url.clone()),
            listen_url: None,
            max_connections: LISTENER_MAX_CONNECTIONS,
            min_connections: 0,
            ..self.clone()
        }
    }

    pub(crate) fn validate_request_timeout(
        &self,
        request_timeout: Duration,
    ) -> Result<(), ValidationErrors> {
        if self.statement_timeout < request_timeout {
            return Ok(());
        }
        validation_result(vec![ValidationError::new(
            "statement_timeout",
            "must be below http.request_timeout",
        )])
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: Secret::new("postgres://localhost/app".to_owned()),
            listen_url: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            min_connections: DEFAULT_MIN_CONNECTIONS,
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
            statement_timeout: DEFAULT_STATEMENT_TIMEOUT,
            lock_timeout: DEFAULT_LOCK_TIMEOUT,
            idle_in_transaction_session_timeout: DEFAULT_IDLE_IN_TRANSACTION_SESSION_TIMEOUT,
            max_lifetime: DEFAULT_MAX_LIFETIME,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }
}

impl Validate for DatabaseConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        if self.url.expose().trim().is_empty() {
            errors.push(ValidationError::new("url", "must not be empty"));
        }
        if self
            .listen_url
            .as_ref()
            .is_some_and(|url| url.expose().trim().is_empty())
        {
            errors.push(ValidationError::new("listen_url", "must not be empty"));
        }
        require_non_zero(self.max_connections, "max_connections", &mut errors);
        if self.min_connections > self.max_connections {
            errors.push(ValidationError::new(
                "min_connections",
                "must not exceed max_connections",
            ));
        }
        for (value, path) in [
            (self.acquire_timeout, "acquire_timeout"),
            (self.statement_timeout, "statement_timeout"),
            (self.lock_timeout, "lock_timeout"),
            (
                self.idle_in_transaction_session_timeout,
                "idle_in_transaction_session_timeout",
            ),
            (self.max_lifetime, "max_lifetime"),
            (self.idle_timeout, "idle_timeout"),
        ] {
            require_non_zero(value.as_secs(), path, &mut errors);
        }
        validation_result(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(listen_url: Option<&str>) -> DatabaseConfig {
        DatabaseConfig {
            url: Secret::new("postgres://pooler/app".to_owned()),
            listen_url: listen_url.map(|url| Secret::new(url.to_owned())),
            max_connections: 20,
            min_connections: 5,
            ..DatabaseConfig::default()
        }
    }

    #[test]
    fn listener_config_prefers_the_direct_url_and_one_connection() {
        let listener = config(Some("postgres://direct/app")).listener_config();
        assert_eq!(listener.url.expose(), "postgres://direct/app");
        assert!(listener.listen_url.is_none());
        assert_eq!(listener.max_connections, 1);
        assert_eq!(listener.min_connections, 0);
        assert_eq!(listener.statement_timeout, DEFAULT_STATEMENT_TIMEOUT);
        listener.validate().expect("listener config is valid");
    }

    #[test]
    fn listener_config_falls_back_to_url() {
        let listener = config(None).listener_config();
        assert_eq!(listener.url.expose(), "postgres://pooler/app");
    }

    #[test]
    fn an_empty_listen_url_is_rejected() {
        let errors = config(Some(" ")).validate().expect_err("empty listen_url");
        let paths: Vec<_> = errors.errors().iter().map(ValidationError::path).collect();
        assert_eq!(paths, ["listen_url"]);
    }
}
