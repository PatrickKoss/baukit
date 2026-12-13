use std::time::Duration;

use serde::Deserialize;
use url::Url;

use crate::{
    LiveSecret, Secret, Validate, ValidationError, ValidationErrors, duration_seconds,
    require_non_zero, validation_result,
};

const DEFAULT_MAX_CONNECTIONS: u32 = 10;
const DEFAULT_MIN_CONNECTIONS: u32 = 1;
const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_STATEMENT_TIMEOUT: Duration = Duration::from_secs(29);
const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_IDLE_IN_TRANSACTION_SESSION_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_MAX_LIFETIME: Duration = Duration::from_secs(30 * 60);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Query parameters that SQLx reads besides the user part of the URL.
const LOGIN_PARAMETERS: [&str; 2] = ["user", "password"];
const CERTIFICATE_PARAMETERS: [&str; 4] = ["sslcert", "ssl-cert", "sslkey", "ssl-key"];
const LISTENER_MAX_CONNECTIONS: u32 = 1;

/// How a process logs in to PostgreSQL.
///
/// With `password` and `client_certificate` the URL holds host, database and TLS settings, and
/// validation refuses one that also carries a user or password. The values go to the server as they
/// are, so a password with URL special characters needs no escaping.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum DatabaseCredentials {
    /// The user and password in the URL.
    #[default]
    Url,
    /// A login role and its password.
    Password {
        /// Login role.
        username: LiveSecret,
        /// Password of the role.
        password: LiveSecret,
    },
    /// A login role and the client certificate that proves it.
    ClientCertificate {
        /// Login role. PostgreSQL compares it with the common name of the certificate.
        username: LiveSecret,
        /// PEM certificate chain, client certificate first.
        cert: LiveSecret,
        /// PEM private key of the client certificate.
        key: LiveSecret,
    },
}

impl DatabaseCredentials {
    fn fields(&self) -> Vec<(&'static str, &LiveSecret)> {
        match self {
            Self::Url => Vec::new(),
            Self::Password { username, password } => {
                vec![
                    ("credentials.username", username),
                    ("credentials.password", password),
                ]
            }
            Self::ClientCertificate {
                username,
                cert,
                key,
            } => vec![
                ("credentials.username", username),
                ("credentials.cert", cert),
                ("credentials.key", key),
            ],
        }
    }

    fn validate_url(&self, url: &LiveSecret) -> Result<(), &'static str> {
        let url = url.current();
        if url.expose().trim().is_empty() {
            return Err("must not be empty");
        }
        let url = Url::parse(url.expose()).map_err(|_| "must be a URL")?;
        if !matches!(self, Self::Url) && carries_login(&url) {
            return Err(
                "must not carry a user or password, because database.credentials sets them",
            );
        }
        if matches!(self, Self::ClientCertificate { .. })
            && has_parameter(&url, &CERTIFICATE_PARAMETERS)
        {
            return Err(
                "must not set sslcert or sslkey, because database.credentials sets the certificate",
            );
        }
        Ok(())
    }
}

fn carries_login(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some() || has_parameter(url, &LOGIN_PARAMETERS)
}

fn has_parameter(url: &Url, names: &[&str]) -> bool {
    url.query_pairs().any(|(key, _)| names.contains(&&*key))
}

/// Database connection, pool, and session-timeout configuration.
///
/// Every duration deserializes from integer seconds.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// Database connection URL. Formatting the wrapper always redacts it.
    pub url: LiveSecret,
    /// Login for `url` and `listen_url`. Omitted, the URL carries it.
    pub credentials: DatabaseCredentials,
    /// Direct PostgreSQL URL for `LISTEN`, when `url` goes through a
    /// transaction-mode pooler such as PgBouncer. The pooler hands the
    /// listening server connection to other clients, so notifications get lost.
    /// `None` listens on `url`.
    pub listen_url: Option<LiveSecret>,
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
    /// most one pooled connection, and the same credentials and session timeouts.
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
            url: LiveSecret::fixed(Secret::new("postgres://localhost/app".to_owned())),
            credentials: DatabaseCredentials::default(),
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
        for (path, url) in [
            ("url", Some(&self.url)),
            ("listen_url", self.listen_url.as_ref()),
        ] {
            let Some(url) = url else { continue };
            if let Err(message) = self.credentials.validate_url(url) {
                errors.push(ValidationError::new(path, message));
            }
        }
        for (path, secret) in self.credentials.fields() {
            if secret.current().expose().trim().is_empty() {
                errors.push(ValidationError::new(path, "must not be empty"));
            }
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
#[path = "tests/database.rs"]
mod tests;
