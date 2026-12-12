//! Opens the direct and Sentinel connections and follows the Sentinel master.

use std::sync::Arc;

use redis::{
    ConnectionAddr, IntoConnectionInfo as _, TlsCertificates, TlsMode,
    aio::{ConnectionManager, MultiplexedConnection},
    sentinel::{SentinelClient, SentinelClientBuilder, SentinelServerType},
};
use tokio::sync::{Mutex, RwLock};

use super::{
    configuration_error,
    settings::RedisConnectionSettings,
    target::{
        RedisTarget, SentinelTarget, Transport, normalize_sentinel_endpoint, parse_redis_target,
        validate_master_name,
    },
};
use crate::RateLimitStoreError;

#[derive(Clone)]
pub(super) enum StoreConnection {
    Direct(ConnectionManager),
    Sentinel(Arc<SentinelState>),
}

pub(super) struct SentinelState {
    client: Mutex<SentinelClient>,
    current: RwLock<ResolvedMaster>,
}

struct ResolvedMaster {
    connection: MultiplexedConnection,
    generation: u64,
}

/// Opens a new connection, reading the TLS files of `settings` again on every call.
pub(super) async fn open_connection(
    settings: &RedisConnectionSettings,
) -> Result<StoreConnection, RateLimitStoreError> {
    let target = parse_redis_target(settings.url())?;
    let certificates = match target.transport() {
        Transport::Tls => Some(settings.tls().load().await?),
        Transport::Plain if settings.tls().is_empty() => None,
        Transport::Plain => {
            return Err(configuration_error(
                "a Redis CA file needs a rediss:// or rediss+sentinel:// URL",
            ));
        }
    };
    match target {
        RedisTarget::Direct { url, .. } => {
            let client = match certificates {
                Some(certificates) => redis::Client::build_with_tls(url, certificates),
                None => redis::Client::open(url),
            }
            .map_err(RateLimitStoreError::new)?;
            let connection = client
                .get_connection_manager()
                .await
                .map_err(RateLimitStoreError::new)?;
            Ok(StoreConnection::Direct(connection))
        }
        RedisTarget::Sentinel(target) => connect_sentinel_target(&target, certificates).await,
    }
}

async fn connect_sentinel_target(
    target: &SentinelTarget,
    certificates: Option<TlsCertificates>,
) -> Result<StoreConnection, RateLimitStoreError> {
    validate_master_name(&target.master_name)?;
    if target.sentinels.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel configuration requires at least one sentinel host",
        ));
    }
    let sentinels = target
        .sentinels
        .iter()
        .map(|endpoint| sentinel_address(endpoint, target.transport))
        .collect::<Result<Vec<_>, _>>()?;
    let mut builder =
        SentinelClientBuilder::new(sentinels, &target.master_name, SentinelServerType::Master)
            .map_err(RateLimitStoreError::new)?;
    if let Some(credentials) = &target.credentials {
        builder = builder.set_client_to_redis_password(&credentials.password);
        if let Some(username) = &credentials.username {
            builder = builder.set_client_to_redis_username(username);
        }
    }
    if let Some(certificates) = certificates {
        builder = builder
            .set_client_to_sentinel_tls_mode(TlsMode::Secure)
            .set_client_to_sentinel_certificates(certificates.clone())
            .set_client_to_redis_tls_mode(TlsMode::Secure)
            .set_client_to_redis_certificates(certificates);
    }
    let mut client = builder.build().map_err(RateLimitStoreError::new)?;
    let connection = client
        .get_async_connection()
        .await
        .map_err(RateLimitStoreError::new)?;
    Ok(StoreConnection::Sentinel(Arc::new(SentinelState {
        client: Mutex::new(client),
        current: RwLock::new(ResolvedMaster {
            connection,
            generation: 0,
        }),
    })))
}

/// Connects without TLS or credentials.
pub(super) async fn connect_sentinel_nodes<I, S>(
    sentinels: I,
    master_name: &str,
) -> Result<StoreConnection, RateLimitStoreError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let target = SentinelTarget {
        transport: Transport::Plain,
        sentinels: sentinels
            .into_iter()
            .map(|sentinel| sentinel.as_ref().to_owned())
            .collect(),
        master_name: master_name.to_owned(),
        credentials: None,
    };
    connect_sentinel_target(&target, None).await
}

fn sentinel_address(
    endpoint: &str,
    transport: Transport,
) -> Result<ConnectionAddr, RateLimitStoreError> {
    normalize_sentinel_endpoint(endpoint, transport)?
        .into_connection_info()
        .map(|info| info.addr().clone())
        .map_err(RateLimitStoreError::new)
}

/// Runs `operation` on the current master, re-resolving it after a failure.
///
/// The scripts are not idempotent, so the operation is retried only when the
/// connection was refused and the command therefore never reached Redis. Any
/// other failure re-resolves the master for later calls and returns the error.
pub(super) async fn with_sentinel_retry<T, F, Fut>(
    state: &SentinelState,
    operation: F,
) -> redis::RedisResult<T>
where
    F: Fn(MultiplexedConnection) -> Fut,
    Fut: std::future::Future<Output = redis::RedisResult<T>>,
{
    let (connection, generation) = {
        let current = state.current.read().await;
        (current.connection.clone(), current.generation)
    };
    let error = match operation(connection).await {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let connection = reresolve_master(state, generation).await?;
    if is_safe_to_retry(&error) {
        operation(connection).await
    } else {
        Err(error)
    }
}

fn is_safe_to_retry(error: &redis::RedisError) -> bool {
    error.is_connection_refusal()
}

async fn reresolve_master(
    state: &SentinelState,
    generation: u64,
) -> redis::RedisResult<MultiplexedConnection> {
    let mut client = state.client.lock().await;
    let mut current = state.current.write().await;
    if current.generation == generation {
        current.connection = client.get_async_connection().await?;
        current.generation = current.generation.wrapping_add(1);
    }
    Ok(current.connection.clone())
}
