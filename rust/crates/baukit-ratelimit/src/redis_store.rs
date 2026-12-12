use std::{
    borrow::Cow,
    fmt,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use redis::aio::ConnectionManager;
use tokio::sync::OnceCell;

use crate::{
    AmountBudgetStore, AmountBudgetStoreDecision, Quota, RateLimitDecision, RateLimitStore,
    RateLimitStoreError,
    kernels::bucket::ScaledQuota,
    redis_scripts::{AMOUNT_BUDGET_SCRIPT, RELEASE_AMOUNT_SCRIPT, TOKEN_BUCKET_SCRIPT},
};

mod connection;
mod settings;
mod startup;
mod target;

pub use settings::RedisConnectionSettings;

use connection::{StoreConnection, connect_sentinel_nodes, open_connection, with_sentinel_retry};

/// Redis adapter using one atomic Lua token-bucket script.
///
/// Direct `redis://` connections use Redis' reconnecting connection manager.
/// `redis+sentinel://` connections discover the named master through Sentinel
/// and re-resolve it once after a failed decision. `rediss://` and
/// `rediss+sentinel://` do the same over TLS.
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
    connection: Arc<OnceCell<StoreConnection>>,
    namespace: Option<Arc<str>>,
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
    /// `redis://` retains the direct reconnecting connection-manager mode.
    /// `redis+sentinel://host1:26379,host2:26379/mymaster` discovers the
    /// writable master through the listed Sentinel nodes.
    /// `redis+sentinel://user:password@host1:26379/mymaster` authenticates to
    /// the discovered data nodes as that ACL user; `:password@` uses the
    /// `default` user. Sentinel nodes themselves are contacted without
    /// credentials. Credentials are taken verbatim (no percent-decoding) and
    /// must not contain `@`, `/`, `,`, `%`, `?`, `#` or whitespace. Sentinel
    /// URLs do not support database selection, query strings, or fragments.
    ///
    /// `rediss://` and `rediss+sentinel://` use TLS. In Sentinel mode it
    /// covers the Sentinel nodes and every master they name, also after a
    /// failover. The client always verifies the certificate chain and the host
    /// name. [`RedisConnectionSettings::with_ca_file`] sets a private CA.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError`] when the URL is invalid or unsupported, the CA file is unusable,
    /// or the first connection to Redis or a Sentinel master fails.
    pub async fn connect(
        settings: impl Into<RedisConnectionSettings>,
    ) -> Result<Self, RateLimitStoreError> {
        open_connection(&settings.into())
            .await
            .map(Self::from_connection)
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
        connect_sentinel_nodes(sentinels, master_name)
            .await
            .map(Self::from_connection)
    }

    /// Creates an adapter from an existing Redis connection manager.
    #[must_use]
    pub fn from_connection_manager(connection: ConnectionManager) -> Self {
        Self::from_connection(StoreConnection::Direct(connection))
    }

    /// Returns `false` while a degraded store still waits for Redis.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connection.initialized()
    }

    fn from_connection(connection: StoreConnection) -> Self {
        Self {
            connection: Arc::new(OnceCell::new_with(Some(connection))),
            namespace: None,
        }
    }

    fn ready(&self) -> Result<&StoreConnection, RateLimitStoreError> {
        self.connection.get().ok_or_else(|| {
            RateLimitStoreError::unavailable("Redis rate-limit store is not connected yet")
        })
    }
}

impl fmt::Debug for RedisRateLimitStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match self.connection.get() {
            Some(StoreConnection::Direct(_)) => "direct",
            Some(StoreConnection::Sentinel(_)) => "sentinel",
            None => "connecting",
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
        let key = key.as_ref();
        let scaled = ScaledQuota::from_quota(quota);
        let ttl_ms = duration_millis_ceil(quota.idle_ttl());
        let (allowed, remaining, retry_ms) = match self.ready()? {
            StoreConnection::Direct(connection) => {
                let mut connection = connection.clone();
                eval_token_bucket(&mut connection, key, scaled, ttl_ms).await
            }
            StoreConnection::Sentinel(state) => {
                with_sentinel_retry(state, |mut connection| async move {
                    eval_token_bucket(&mut connection, key, scaled, ttl_ms).await
                })
                .await
            }
        }
        .map_err(RateLimitStoreError::new)?;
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
        let key = key.as_ref();
        let (allowed, remaining) = match self.ready()? {
            StoreConnection::Direct(connection) => {
                let mut connection = connection.clone();
                eval_amount_budget(&mut connection, key, amount, limit, reset_at_ms).await
            }
            StoreConnection::Sentinel(state) => {
                with_sentinel_retry(state, |mut connection| async move {
                    eval_amount_budget(&mut connection, key, amount, limit, reset_at_ms).await
                })
                .await
            }
        }
        .map_err(RateLimitStoreError::new)?;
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
        let key = key.as_ref();
        let (allowed, remaining) = match self.ready()? {
            StoreConnection::Direct(connection) => {
                let mut connection = connection.clone();
                eval_release_amount(&mut connection, key, amount, limit, reset_at_ms).await
            }
            StoreConnection::Sentinel(state) => {
                with_sentinel_retry(state, |mut connection| async move {
                    eval_release_amount(&mut connection, key, amount, limit, reset_at_ms).await
                })
                .await
            }
        }
        .map_err(RateLimitStoreError::new)?;
        Ok(AmountBudgetStoreDecision {
            allowed: allowed == 1,
            remaining,
        })
    }
}

async fn eval_token_bucket<C>(
    connection: &mut C,
    key: &str,
    scaled: ScaledQuota,
    ttl_ms: u64,
) -> redis::RedisResult<(i64, u64, u64)>
where
    C: redis::aio::ConnectionLike + Send + Unpin,
{
    redis::cmd("EVAL")
        .arg(TOKEN_BUCKET_SCRIPT)
        .arg(1)
        .arg(key)
        .arg(scaled.capacity)
        .arg(scaled.rate)
        .arg(scaled.cost)
        .arg(ttl_ms)
        .query_async(connection)
        .await
}

async fn eval_amount_budget<C>(
    connection: &mut C,
    key: &str,
    amount: i64,
    limit: i64,
    reset_at_ms: i64,
) -> redis::RedisResult<(i64, u64)>
where
    C: redis::aio::ConnectionLike + Send + Unpin,
{
    redis::cmd("EVAL")
        .arg(AMOUNT_BUDGET_SCRIPT)
        .arg(1)
        .arg(key)
        .arg(amount)
        .arg(limit)
        .arg(reset_at_ms)
        .query_async(connection)
        .await
}

async fn eval_release_amount<C>(
    connection: &mut C,
    key: &str,
    amount: i64,
    limit: i64,
    reset_at_ms: i64,
) -> redis::RedisResult<(i64, u64)>
where
    C: redis::aio::ConnectionLike + Send + Unpin,
{
    redis::cmd("EVAL")
        .arg(RELEASE_AMOUNT_SCRIPT)
        .arg(1)
        .arg(key)
        .arg(amount)
        .arg(limit)
        .arg(reset_at_ms)
        .query_async(connection)
        .await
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
    use baukit_config::{RateLimitConfig, Secret};

    use super::*;
    use crate::RateLimitOptions;

    #[tokio::test]
    async fn disabled_scopes_skip_redis_url_parsing_and_connection() {
        let mut config = RateLimitConfig::default();
        config.identity.enabled = false;
        config.ip.enabled = false;
        config.redis_url = Secret::new("not a Redis URL".to_owned());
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
