//! Opens one connection to Redis, direct or to the master that Sentinel names.

use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use redis::{
    AsyncConnectionConfig, ConnectionAddr, ConnectionInfo, IntoConnectionInfo as _,
    ProtocolVersion, PushInfo, PushKind, RedisConnectionInfo, RedisError, TlsCertificates, TlsMode,
    aio::MultiplexedConnection,
    sentinel::{SentinelClient, SentinelClientBuilder, SentinelServerType},
};

use super::{
    configuration_error,
    settings::{Login, SettingsVersion, SettingsView},
    target::{
        NodeCredentials, RedisTarget, SentinelTarget, Transport, normalize_sentinel_endpoint,
        parse_redis_target,
    },
};
use crate::RateLimitStoreError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Direct,
    Sentinel,
}

/// One connection and what it was opened with. It closes when the last command drops its `Arc`.
pub(super) struct OpenConnection {
    pub(super) connection: MultiplexedConnection,
    pub(super) mode: Mode,
    pub(super) version: SettingsVersion,
    unusable: Arc<AtomicBool>,
}

impl OpenConnection {
    /// Returns `false` once the server closed the connection or a command showed that it is bad.
    pub(super) fn is_usable(&self) -> bool {
        !self.unusable.load(Ordering::Acquire)
    }

    /// Makes the next command open a new connection when `error` calls for one.
    ///
    /// After any failure the named Sentinel master may be a different node.
    pub(super) fn note_failure(&self, error: &RedisError) {
        if self.mode == Mode::Sentinel || error.is_unrecoverable_error() {
            self.unusable.store(true, Ordering::Release);
        }
    }
}

pub(super) async fn open_connection(
    settings: SettingsView,
) -> Result<OpenConnection, RateLimitStoreError> {
    let target = parse_redis_target(&settings.url)?;
    let certificates = match target.transport() {
        Transport::Tls => Some(settings.tls_certificates()),
        Transport::Plain if settings.needs_tls() => {
            return Err(configuration_error(
                "a Redis CA file or client certificate needs a rediss:// or rediss+sentinel:// URL",
            ));
        }
        Transport::Plain => None,
    };
    let unusable = Arc::new(AtomicBool::new(false));
    let config = notify_when_closed(&unusable);
    let (mode, connection) = match target {
        RedisTarget::Direct { url, .. } => {
            let connection = direct_client(url, &settings.login, certificates)
                .map_err(RateLimitStoreError::new)?
                .get_multiplexed_async_connection_with_config(&config)
                .await;
            (Mode::Direct, connection)
        }
        RedisTarget::Sentinel(target) => {
            let connection = sentinel_client(&target, &settings.login, certificates)?
                .get_async_connection_with_config(&config)
                .await;
            (Mode::Sentinel, connection)
        }
    };
    let connection = connection.map_err(RateLimitStoreError::new)?;
    settings.login.record_lifetime();
    Ok(OpenConnection {
        connection,
        mode,
        version: settings.version,
        unusable,
    })
}

/// The scripts must not run twice, so a command may only go to a new connection when it was never
/// sent on the old one. The error of a closed connection does not tell, but this notice arrives as
/// soon as the server closes. The `redis` crate delivers it only with RESP3.
fn notify_when_closed(unusable: &Arc<AtomicBool>) -> AsyncConnectionConfig {
    let unusable = Arc::clone(unusable);
    AsyncConnectionConfig::new().set_push_sender(move |push: PushInfo| {
        if push.kind == PushKind::Disconnection {
            unusable.store(true, Ordering::Release);
        }
        Ok::<(), Infallible>(())
    })
}

fn direct_client(
    url: &str,
    login: &Login,
    certificates: Option<TlsCertificates>,
) -> redis::RedisResult<redis::Client> {
    let info = url.into_connection_info()?;
    let url_settings = info.redis_settings();
    let without_login = RedisConnectionInfo::default().set_db(url_settings.db());
    let redis_settings = match login {
        Login::Url => url_settings.clone(),
        Login::Password { username, password } => {
            without_login.set_username(username).set_password(password)
        }
        Login::ClientCertificate(_) => without_login,
    };
    let info: ConnectionInfo =
        info.set_redis_settings(redis_settings.set_protocol(ProtocolVersion::RESP3));
    match certificates {
        Some(certificates) => redis::Client::build_with_tls(info, certificates),
        None => redis::Client::open(info),
    }
}

fn sentinel_client(
    target: &SentinelTarget,
    login: &Login,
    certificates: Option<TlsCertificates>,
) -> Result<SentinelClient, RateLimitStoreError> {
    let sentinels = target
        .sentinels
        .iter()
        .map(|endpoint| sentinel_address(endpoint, target.transport))
        .collect::<Result<Vec<_>, _>>()?;
    let mut builder =
        SentinelClientBuilder::new(sentinels, &target.master_name, SentinelServerType::Master)
            .map_err(RateLimitStoreError::new)?
            .set_client_to_redis_protocol(ProtocolVersion::RESP3);
    let (username, password) = match login {
        Login::Url => match &target.credentials {
            Some(NodeCredentials { username, password }) => (username.as_ref(), Some(password)),
            None => (None, None),
        },
        Login::Password { username, password } => (Some(username), Some(password)),
        Login::ClientCertificate(_) => (None, None),
    };
    if let Some(username) = username {
        builder = builder.set_client_to_redis_username(username);
    }
    if let Some(password) = password {
        builder = builder.set_client_to_redis_password(password);
    }
    if let Some(certificates) = certificates {
        builder = builder
            .set_client_to_sentinel_tls_mode(TlsMode::Secure)
            .set_client_to_sentinel_certificates(certificates.clone())
            .set_client_to_redis_tls_mode(TlsMode::Secure)
            .set_client_to_redis_certificates(certificates);
    }
    builder.build().map_err(RateLimitStoreError::new)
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
