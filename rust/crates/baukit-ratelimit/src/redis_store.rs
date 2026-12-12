use std::{
    borrow::Cow,
    fmt,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use redis::{FromRedisValue, aio::ConnectionManager};

use crate::{
    AmountBudgetStore, AmountBudgetStoreDecision, Quota, RateLimitDecision, RateLimitStore,
    RateLimitStoreError,
    kernels::bucket::ScaledQuota,
    redis_scripts::{AMOUNT_BUDGET_SCRIPT, RELEASE_AMOUNT_SCRIPT, TOKEN_BUCKET_SCRIPT},
};

mod client_certificate;
mod connection;
mod link;
mod settings;
mod startup;
mod target;

pub use settings::RedisConnectionSettings;

use connection::Mode;
use link::Link;
use target::sentinel_url;

const DEPENDENCY: &str = "redis";

/// Redis adapter using one atomic Lua token-bucket script.
///
/// `redis://` connects to one server. `redis+sentinel://` discovers the named
/// master through Sentinel. `rediss://` and `rediss+sentinel://` do the same
/// over TLS.
///
/// The store opens a new connection when a credential or the CA file of its
/// [`RedisConnectionSettings`] changed, and swaps it in once it works. Commands
/// do not wait for that. It also opens one, for the next command, after the
/// server closed the connection, and in Sentinel mode after any failed command.
/// It never sends a command twice.
///
/// The connect functions start a task that looks for changed settings. Call
/// them inside a Tokio runtime. The task ends when the last clone of the store
/// drops.
///
/// An optional key namespace is prepended to every key of every operation, so
/// a tenant restricted by a Redis ACL pattern `~<namespace>*` never touches
/// keys outside it.
///
/// A store from [`Self::connect_or_degraded`] may start without a connection.
/// Until a background task connects it, every decision fails with
/// [`RateLimitStoreError`] and the layer applies its fail mode.
#[derive(Clone)]
pub struct RedisRateLimitStore {
    connection: StoreConnection,
    namespace: Option<Arc<str>>,
}

#[derive(Clone)]
enum StoreConnection {
    Link(Arc<Link>),
    Manager(ConnectionManager),
}

impl RedisRateLimitStore {
    /// Prepends `namespace` to every key this store reads or writes.
    ///
    /// The empty string removes the namespace. A non-empty namespace must end
    /// with `:` and contain no whitespace or Redis glob characters.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError`] when `namespace` is invalid.
    pub fn with_key_namespace(mut self, namespace: &str) -> Result<Self, RateLimitStoreError> {
        baukit_config::validate_redis_key_namespace(namespace).map_err(|reason| {
            configuration_error(format!("invalid Redis key namespace: {reason}"))
        })?;
        self.namespace = (!namespace.is_empty()).then(|| Arc::from(namespace));
        Ok(self)
    }

    fn store_key<'k>(&self, key: &'k str) -> Cow<'k, str> {
        namespaced_key(self.namespace.as_deref(), key)
    }

    /// Connects to the Redis target that the URL in `settings` selects.
    ///
    /// `redis://` connects to that server.
    /// `redis+sentinel://host1:26379,host2:26379/mymaster` discovers the
    /// writable master through the listed Sentinel nodes.
    /// `redis+sentinel://user:password@host1:26379/mymaster` authenticates to
    /// the discovered data nodes as that ACL user; `:password@` uses the
    /// `default` user. Sentinel nodes themselves are contacted without
    /// credentials. Credentials are taken verbatim (no percent-decoding) and
    /// must not contain `@`, `/`, `,`, `%`, `?`, `#` or whitespace. Sentinel
    /// URLs do not support database selection, query strings, or fragments.
    /// [`RedisConnectionSettings::with_credentials`] has none of these limits.
    ///
    /// The store speaks RESP3, whatever `protocol` the URL names, so Redis must
    /// be version 6 or later.
    ///
    /// `rediss://` and `rediss+sentinel://` use TLS. In Sentinel mode it
    /// covers the Sentinel nodes and every master they name, also after a
    /// failover. The client always verifies the certificate chain and the host
    /// name. [`RedisConnectionSettings::with_ca_file`] sets a private CA.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError`] when the URL is invalid or unsupported, the CA file is unusable,
    /// or the one attempt to connect to Redis or a Sentinel master fails.
    pub async fn connect(
        settings: impl Into<RedisConnectionSettings>,
    ) -> Result<Self, RateLimitStoreError> {
        Link::connect(&settings.into()).await.map(Self::from_link)
    }

    /// Connects through Sentinel without TLS and discovers the writable Redis master.
    ///
    /// Each Sentinel endpoint must be an unauthenticated `host:port` string;
    /// bracketed IPv6 addresses such as `[::1]:26379` are accepted. At least
    /// one endpoint and a non-empty master name are required.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError`] for an empty master name, no or malformed Sentinel endpoints, or
    /// when master discovery or the connection fails.
    pub async fn connect_sentinel<I, S>(
        sentinels: I,
        master_name: &str,
    ) -> Result<Self, RateLimitStoreError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::connect(sentinel_url(sentinels, master_name)?).await
    }

    /// Creates an adapter from an existing Redis connection manager.
    ///
    /// The manager reconnects on its own and keeps the credentials it was built with.
    #[must_use]
    pub fn from_connection_manager(connection: ConnectionManager) -> Self {
        Self {
            connection: StoreConnection::Manager(connection),
            namespace: None,
        }
    }

    /// Returns `false` while a degraded store still waits for Redis.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        match &self.connection {
            StoreConnection::Link(link) => link.mode().is_some(),
            StoreConnection::Manager(_) => true,
        }
    }

    fn from_link(link: Arc<Link>) -> Self {
        Self {
            connection: StoreConnection::Link(link),
            namespace: None,
        }
    }

    async fn query<T: FromRedisValue>(
        &self,
        command: &redis::Cmd,
    ) -> Result<T, RateLimitStoreError> {
        match &self.connection {
            StoreConnection::Link(link) => link.query(command).await,
            StoreConnection::Manager(manager) => command
                .query_async(&mut manager.clone())
                .await
                .map_err(RateLimitStoreError::new),
        }
    }
}

impl fmt::Debug for RedisRateLimitStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match &self.connection {
            StoreConnection::Manager(_) => "direct",
            StoreConnection::Link(link) => match link.mode() {
                Some(Mode::Direct) => "direct",
                Some(Mode::Sentinel) => "sentinel",
                None => "connecting",
            },
        };
        formatter
            .debug_struct("RedisRateLimitStore")
            .field("mode", &mode)
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}

impl RateLimitStore for RedisRateLimitStore {
    async fn check_and_consume(
        &self,
        key: &str,
        quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        let key = self.store_key(key);
        let scaled = ScaledQuota::from_quota(quota);
        let ttl_ms = duration_millis_ceil(quota.idle_ttl());
        let (allowed, remaining, retry_ms): (i64, u64, u64) = self
            .query(&token_bucket_command(&key, scaled, ttl_ms))
            .await?;
        Ok(if allowed == 1 {
            RateLimitDecision::allowed(remaining)
        } else {
            RateLimitDecision::limited(remaining, Duration::from_millis(retry_ms))
        })
    }
}

impl AmountBudgetStore for RedisRateLimitStore {
    async fn check_and_consume_amount(
        &self,
        key: &str,
        amount: u64,
        limit: u64,
        now: SystemTime,
        reset_at: SystemTime,
    ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
        if reset_at <= now {
            return Err(RateLimitStoreError::unavailable(
                "amount-budget reset must be after the current time",
            ));
        }
        let amount = i64::try_from(amount).map_err(|_| {
            RateLimitStoreError::unavailable("amount-budget amount exceeds Redis integer range")
        })?;
        let limit = i64::try_from(limit).map_err(|_| {
            RateLimitStoreError::unavailable("amount-budget limit exceeds Redis integer range")
        })?;
        let reset_at_ms = system_time_millis_ceil(reset_at)?;
        let key = self.store_key(key);
        let (allowed, remaining): (i64, u64) = self
            .query(&amount_command(
                AMOUNT_BUDGET_SCRIPT,
                &key,
                amount,
                limit,
                reset_at_ms,
            ))
            .await?;
        Ok(AmountBudgetStoreDecision {
            allowed: allowed == 1,
            remaining,
        })
    }

    async fn release_amount(
        &self,
        key: &str,
        amount: u64,
        limit: u64,
        now: SystemTime,
        reset_at: SystemTime,
    ) -> Result<AmountBudgetStoreDecision, RateLimitStoreError> {
        if reset_at <= now {
            return Err(RateLimitStoreError::unavailable(
                "amount-budget reset must be after the current time",
            ));
        }
        let amount = i64::try_from(amount).map_err(|_| {
            RateLimitStoreError::unavailable("amount-budget amount exceeds Redis integer range")
        })?;
        let limit = i64::try_from(limit).map_err(|_| {
            RateLimitStoreError::unavailable("amount-budget limit exceeds Redis integer range")
        })?;
        let reset_at_ms = system_time_millis_ceil(reset_at)?;
        let key = self.store_key(key);
        let (allowed, remaining): (i64, u64) = self
            .query(&amount_command(
                RELEASE_AMOUNT_SCRIPT,
                &key,
                amount,
                limit,
                reset_at_ms,
            ))
            .await?;
        Ok(AmountBudgetStoreDecision {
            allowed: allowed == 1,
            remaining,
        })
    }
}

fn token_bucket_command(key: &str, scaled: ScaledQuota, ttl_ms: u64) -> redis::Cmd {
    let mut command = redis::cmd("EVAL");
    command
        .arg(TOKEN_BUCKET_SCRIPT)
        .arg(1)
        .arg(key)
        .arg(scaled.capacity)
        .arg(scaled.rate)
        .arg(scaled.cost)
        .arg(ttl_ms);
    command
}

fn amount_command(
    script: &str,
    key: &str,
    amount: i64,
    limit: i64,
    reset_at_ms: i64,
) -> redis::Cmd {
    let mut command = redis::cmd("EVAL");
    command
        .arg(script)
        .arg(1)
        .arg(key)
        .arg(amount)
        .arg(limit)
        .arg(reset_at_ms);
    command
}

fn namespaced_key<'k>(namespace: Option<&str>, key: &'k str) -> Cow<'k, str> {
    match namespace {
        Some(namespace) => Cow::Owned(format!("{namespace}{key}")),
        None => Cow::Borrowed(key),
    }
}

fn configuration_error(message: impl Into<String>) -> RateLimitStoreError {
    RateLimitStoreError::new(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        message.into(),
    ))
}

fn duration_millis_ceil(duration: Duration) -> u64 {
    let rounded = duration.as_nanos().div_ceil(1_000_000);
    u64::try_from(rounded.clamp(1, i64::MAX as u128)).unwrap_or(i64::MAX as u64)
}

fn system_time_millis_ceil(time: SystemTime) -> Result<i64, RateLimitStoreError> {
    let duration = time.duration_since(UNIX_EPOCH).map_err(|_| {
        RateLimitStoreError::unavailable("amount-budget reset precedes the Unix epoch")
    })?;
    let millis = duration.as_nanos().div_ceil(1_000_000);
    i64::try_from(millis).map_err(|_| {
        RateLimitStoreError::unavailable("amount-budget reset exceeds Redis timestamp range")
    })
}

#[cfg(test)]
mod tests {
    use baukit_config::{LiveSecret, RateLimitConfig, Secret};

    use super::*;
    use crate::RateLimitOptions;

    #[tokio::test]
    async fn disabled_scopes_skip_redis_url_parsing_and_connection() {
        let mut config = RateLimitConfig::default();
        config.identity.enabled = false;
        config.ip.enabled = false;
        config.redis_url = LiveSecret::fixed(Secret::new("not a Redis URL".to_owned()));
        let options = RateLimitOptions::from_config(&config).expect("disabled options");

        let store = RedisRateLimitStore::connect_if_enabled(&options, Duration::from_secs(1))
            .await
            .expect("disabled limiter");

        assert!(store.is_none());
    }

    #[test]
    fn namespace_prefixes_store_keys() {
        assert_eq!(
            namespaced_key(Some("tenant-a:"), "rl:id:alice"),
            "tenant-a:rl:id:alice"
        );
        assert_eq!(namespaced_key(None, "rl:id:alice"), "rl:id:alice");
    }
}
