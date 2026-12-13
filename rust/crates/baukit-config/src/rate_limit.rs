use std::{path::PathBuf, time::Duration};

use serde::{Deserialize, Deserializer, Serialize};

const DEFAULT_IPV6_PREFIX_LEN: u8 = 64;
const MAX_IPV6_PREFIX_LEN: u8 = 128;

use crate::{
    Environment, LiveSecret, Secret, Validate, ValidationError, ValidationErrors, duration_seconds,
    require_non_zero, validate_redis_key_namespace, validation_result,
};

/// Whether request processing continues when the rate-limit store is unavailable.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitFailMode {
    /// Record the store error and allow the request to continue.
    #[default]
    Open,
    /// Record the store error and reject the request.
    Closed,
}

/// Configuration for one token-bucket rate-limit scope.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct RateLimitScopeConfig {
    /// Whether this scope is evaluated.
    pub enabled: bool,
    /// Tokens refilled during each period.
    pub requests_per_period: u64,
    /// Refill period, in integer seconds on input.
    #[serde(with = "duration_seconds")]
    pub period: Duration,
    /// Extra tokens available above the steady-period request count.
    pub burst: u64,
}

impl RateLimitScopeConfig {
    fn identity_default() -> Self {
        Self {
            enabled: true,
            requests_per_period: 60,
            period: Duration::from_secs(60),
            burst: 10,
        }
    }

    fn ip_default() -> Self {
        Self {
            enabled: true,
            requests_per_period: 6_000,
            period: Duration::from_secs(60),
            burst: 500,
        }
    }

    fn validate_into(&self, path: &str, errors: &mut Vec<ValidationError>) {
        if !self.enabled {
            return;
        }
        require_non_zero(
            self.requests_per_period,
            &format!("{path}.requests_per_period"),
            errors,
        );
        require_non_zero(self.period.as_nanos(), &format!("{path}.period"), errors);
        if self.requests_per_period.checked_add(self.burst).is_none() {
            errors.push(ValidationError::new(
                format!("{path}.burst"),
                "must not overflow the bucket capacity",
            ));
        }
    }
}

impl Default for RateLimitScopeConfig {
    fn default() -> Self {
        Self::identity_default()
    }
}

/// How the store logs in to Redis.
///
/// With `password` and `client_certificate` the URL holds the hosts and TLS settings, and
/// validation refuses one that also carries a user or password. The values go to the server as they
/// are, so a password with URL special characters needs no escaping.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum RedisCredentials {
    /// The user and password in the URL, if it has any.
    #[default]
    Url,
    /// An ACL user and its password.
    Password {
        /// ACL user.
        username: LiveSecret,
        /// Password of the user.
        password: LiveSecret,
    },
    /// The client certificate that Redis maps to an ACL user. It needs a TLS URL.
    ClientCertificate {
        /// ACL user. Redis takes it from the common name of the certificate, so both must match.
        username: LiveSecret,
        /// PEM certificate chain, client certificate first.
        cert: LiveSecret,
        /// PEM private key of the client certificate.
        key: LiveSecret,
    },
}

impl RedisCredentials {
    fn fields(&self) -> Vec<(&'static str, &LiveSecret)> {
        match self {
            Self::Url => Vec::new(),
            Self::Password { username, password } => vec![
                ("redis_credentials.username", username),
                ("redis_credentials.password", password),
            ],
            Self::ClientCertificate {
                username,
                cert,
                key,
            } => vec![
                ("redis_credentials.username", username),
                ("redis_credentials.cert", cert),
                ("redis_credentials.key", key),
            ],
        }
    }

    fn validate_url(&self, url: &str) -> Result<(), &'static str> {
        if url.trim().is_empty() {
            return Err("must not be empty");
        }
        if matches!(self, Self::Url) {
            return Ok(());
        }
        if carries_login(url) {
            return Err(
                "must not carry a user or password, because rate_limit.redis_credentials sets them",
            );
        }
        if matches!(self, Self::ClientCertificate { .. }) && !url.starts_with("rediss") {
            return Err("must be a rediss:// or rediss+sentinel:// URL for a client certificate");
        }
        Ok(())
    }
}

/// Works on the text, because `Url` cannot parse the host list of a Sentinel URL.
fn carries_login(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#'])
        .next()
        .is_some_and(|authority| authority.contains('@'))
}

/// Shared Redis-backed identity and client-IP rate-limit configuration.
///
/// Environment overrides use the standard nested naming convention, for
/// example `<PREFIX>__RATE_LIMIT__REDIS_URL` and
/// `<PREFIX>__RATE_LIMIT__IDENTITY__REQUESTS_PER_PERIOD`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct RateLimitConfig {
    /// Redis connection URL. Debug and display formatting redact its value.
    pub redis_url: LiveSecret,
    /// Login for `redis_url`. Omitted, the URL carries it.
    pub redis_credentials: RedisCredentials,
    /// PEM file with the certificates to trust for a `rediss://` or
    /// `rediss+sentinel://` URL. Unset trusts the bundled Mozilla roots.
    pub redis_ca_file: Option<PathBuf>,
    /// Authenticated-principal scope, intentionally lower than the IP net.
    pub identity: RateLimitScopeConfig,
    /// Client-IP safety-net scope.
    #[serde(
        default = "RateLimitScopeConfig::ip_default",
        deserialize_with = "deserialize_ip_rate_limit_scope"
    )]
    pub ip: RateLimitScopeConfig,
    /// Behavior when the backing store cannot make a decision.
    ///
    /// Defaults to [`RateLimitFailMode::Open`], so a store outage disables
    /// limiting. Set `closed` where availability matters less than abuse
    /// protection.
    pub fail_mode: RateLimitFailMode,
    /// Number of trusted reverse-proxy hops, including the socket peer.
    ///
    /// Zero (the default) ignores `X-Forwarded-For` and keys the IP scope on
    /// the socket peer. Set it to the number of proxies in front of the
    /// service that append to `X-Forwarded-For`; any larger value lets
    /// clients choose their own bucket. Deployments outside local that set a
    /// nonzero value must document the ingress topology it reflects.
    pub trusted_proxy_hops: usize,
    /// Prefix length that groups IPv6 clients into one IP-scope bucket.
    ///
    /// Defaults to 64, one bucket per typical end-site subnet. IPv4 and
    /// IPv4-mapped IPv6 addresses always bucket per address.
    pub ipv6_prefix_len: u8,
    /// Prefix prepended to all Redis and in-memory keys.
    pub key_prefix: String,
    /// Tenant namespace the Redis store prepends to every key it touches.
    ///
    /// Empty by default. When set it must end with `:` and contain no
    /// whitespace or Redis glob characters (`*`, `?`, `[`, `]`), so it can be
    /// used verbatim as a Redis ACL key pattern `~<namespace>*`.
    pub redis_key_namespace: String,
}

fn deserialize_ip_rate_limit_scope<'de, D>(
    deserializer: D,
) -> Result<RateLimitScopeConfig, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct PartialScope {
        enabled: Option<bool>,
        requests_per_period: Option<u64>,
        period: Option<u64>,
        burst: Option<u64>,
    }

    let partial = PartialScope::deserialize(deserializer)?;
    let defaults = RateLimitScopeConfig::ip_default();
    Ok(RateLimitScopeConfig {
        enabled: partial.enabled.unwrap_or(defaults.enabled),
        requests_per_period: partial
            .requests_per_period
            .unwrap_or(defaults.requests_per_period),
        period: partial.period.map_or(defaults.period, Duration::from_secs),
        burst: partial.burst.unwrap_or(defaults.burst),
    })
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            redis_url: LiveSecret::fixed(Secret::new("redis://127.0.0.1/".to_owned())),
            redis_credentials: RedisCredentials::default(),
            redis_ca_file: None,
            identity: RateLimitScopeConfig::identity_default(),
            ip: RateLimitScopeConfig::ip_default(),
            fail_mode: RateLimitFailMode::Open,
            trusted_proxy_hops: 0,
            ipv6_prefix_len: DEFAULT_IPV6_PREFIX_LEN,
            key_prefix: "rl:".to_owned(),
            redis_key_namespace: String::new(),
        }
    }
}

impl Validate for RateLimitConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        self.identity.validate_into("identity", &mut errors);
        self.ip.validate_into("ip", &mut errors);
        if let Err(message) = self
            .redis_credentials
            .validate_url(self.redis_url.current().expose())
        {
            errors.push(ValidationError::new("redis_url", message));
        }
        for (path, secret) in self.redis_credentials.fields() {
            if secret.current().expose().trim().is_empty() {
                errors.push(ValidationError::new(path, "must not be empty"));
            }
        }
        if self
            .redis_ca_file
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            errors.push(ValidationError::new("redis_ca_file", "must not be empty"));
        }
        if self.key_prefix.trim().is_empty() {
            errors.push(ValidationError::new("key_prefix", "must not be empty"));
        }
        if let Err(message) = validate_redis_key_namespace(&self.redis_key_namespace) {
            errors.push(ValidationError::new("redis_key_namespace", message));
        }
        if self.trusted_proxy_hops > 32 {
            errors.push(ValidationError::new(
                "trusted_proxy_hops",
                "must be at most 32",
            ));
        }
        if !(1..=MAX_IPV6_PREFIX_LEN).contains(&self.ipv6_prefix_len) {
            errors.push(ValidationError::new(
                "ipv6_prefix_len",
                "must be between 1 and 128",
            ));
        }
        validation_result(errors)
    }
}

impl RateLimitConfig {
    /// Validates the configuration together with rules that depend on the deployment.
    ///
    /// Outside [`Environment::Local`], at least one request scope must be
    /// enabled so no deployed service runs without request limiting.
    ///
    /// # Errors
    ///
    /// Returns every problem [`Validate::validate`] finds, plus
    /// `identity.enabled` when both scopes are disabled outside local.
    pub fn validate_in(&self, environment: Environment) -> Result<(), ValidationErrors> {
        let mut errors = self
            .validate()
            .err()
            .map(ValidationErrors::into_errors)
            .unwrap_or_default();
        if environment != Environment::Local && !self.identity.enabled && !self.ip.enabled {
            errors.push(ValidationError::new(
                "identity.enabled",
                "at least one rate-limit scope must be enabled outside local",
            ));
        }
        validation_result(errors)
    }
}

#[cfg(test)]
#[path = "tests/rate_limit.rs"]
mod tests;
