//! Opens the direct and Sentinel connections and follows the Sentinel master.

use redis::{
    RedisConnectionInfo,
    aio::{ConnectionManager, MultiplexedConnection},
    sentinel::{SentinelClient, SentinelNodeConnectionInfo, SentinelServerType},
};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use super::{
    configuration_error,
    target::{
        NodeCredentials, RedisTarget, normalize_sentinel_endpoint, parse_redis_target,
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

impl NodeCredentials {
    fn connection_info(&self) -> SentinelNodeConnectionInfo {
        let mut info = RedisConnectionInfo::default().set_password(&self.password);
        if let Some(username) = &self.username {
            info = info.set_username(username);
        }
        SentinelNodeConnectionInfo::default().set_redis_connection_info(info)
    }
}

pub(super) async fn open_connection(
    redis_url: &str,
) -> Result<StoreConnection, RateLimitStoreError> {
    match parse_redis_target(redis_url)? {
        RedisTarget::Direct(redis_url) => {
            let client = redis::Client::open(redis_url).map_err(RateLimitStoreError::new)?;
            let connection = client
                .get_connection_manager()
                .await
                .map_err(RateLimitStoreError::new)?;
            Ok(StoreConnection::Direct(connection))
        }
        RedisTarget::Sentinel(target) => {
            let node_info = target
                .credentials
                .as_ref()
                .map(NodeCredentials::connection_info);
            connect_sentinel_nodes(target.sentinels, &target.master_name, node_info).await
        }
    }
}

pub(super) async fn connect_sentinel_nodes<I, S>(
    sentinels: I,
    master_name: &str,
    node_info: Option<SentinelNodeConnectionInfo>,
) -> Result<StoreConnection, RateLimitStoreError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    validate_master_name(master_name)?;
    let sentinels = sentinels
        .into_iter()
        .map(|sentinel| normalize_sentinel_endpoint(sentinel.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    if sentinels.is_empty() {
        return Err(configuration_error(
            "Redis Sentinel configuration requires at least one sentinel host",
        ));
    }

    let mut client = SentinelClient::build(
        sentinels,
        master_name.to_owned(),
        node_info,
        SentinelServerType::Master,
    )
    .map_err(RateLimitStoreError::new)?;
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
