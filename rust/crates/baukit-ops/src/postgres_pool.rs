//! PostgreSQL pool construction from [`DatabaseConfig`].

use std::{io, time::Duration};

use baukit_config::DatabaseConfig;
use sqlx::{
    Connection as _, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::time::timeout;

use crate::postgres_credentials::LoginSource;

/// How much longer than `statement_timeout` a released connection may take to answer.
const RELEASE_MARGIN: Duration = Duration::from_secs(5);

/// Builds options from the current credentials and adds the session timeouts as startup parameters.
///
/// Every connection opened with these options runs with the configured
/// `statement_timeout`, `lock_timeout` and `idle_in_transaction_session_timeout`.
///
/// # Errors
///
/// Returns [`sqlx::Error::Configuration`] when the URL is not a valid PostgreSQL URL, when the
/// client certificate and its key cannot be read or do not belong together, or when the credentials
/// come from separate configuration loads.
pub fn connect_options(config: &DatabaseConfig) -> Result<PgConnectOptions, sqlx::Error> {
    let options = LoginSource::new(config)?.options()?;
    Ok(options.options([
        ("statement_timeout", milliseconds(config.statement_timeout)),
        ("lock_timeout", milliseconds(config.lock_timeout)),
        (
            "idle_in_transaction_session_timeout",
            milliseconds(config.idle_in_transaction_session_timeout),
        ),
    ]))
}

/// Pool options with the configured size limits, acquire timeout and lifetimes.
///
/// When a timeout or a disconnected client drops a query, its connection returns to the pool with
/// the statement in flight. It then has the configured `statement_timeout` plus 5 seconds to answer,
/// 34 seconds by default and 605 in the generated worker, which sets `statement_timeout` to the job
/// timeout. After that it closes and frees its place. sqlx alone waits without a limit,
/// also when the network dropped the connection. With a shorter wait the pool could open more
/// connections than `max_connections` while the server still works on dropped statements. That can
/// happen to a statement whose session raised `statement_timeout` or turned it off, because its
/// connection closes by the configured value and PostgreSQL works on. A validated configuration has
/// no `statement_timeout` of 0.
///
/// Two dead connections stay until TCP gives up, on Linux after about 15 minutes. One lost its
/// network after its last answer, so nothing is in flight at its return and sqlx pings it. The other
/// has a statement larger than the socket's send buffer, such as one with large bind parameters,
/// which sqlx still tries to send before it closes.
///
/// The options use [`PgPoolOptions::after_release`] for this. A callback of your own replaces it, and
/// a dead connection then keeps its place again.
pub fn pool_options(config: &DatabaseConfig) -> PgPoolOptions {
    let limit = config.statement_timeout.saturating_add(RELEASE_MARGIN);
    PgPoolOptions::new()
        .max_connections(config.max_connections)
        .min_connections(config.min_connections)
        .acquire_timeout(config.acquire_timeout)
        .max_lifetime(config.max_lifetime)
        .idle_timeout(config.idle_timeout)
        .after_release(move |connection, _| Box::pin(settle(connection, limit)))
}

/// Waits for the answers that are still in flight. Without any it sends nothing, unlike a ping.
async fn settle(connection: &mut PgConnection, limit: Duration) -> Result<bool, sqlx::Error> {
    timeout(limit, connection.flush())
        .await
        .map_err(|_| sqlx::Error::from(io::Error::from(io::ErrorKind::TimedOut)))?
        .map(|()| true)
}

/// Connects a pool built from [`pool_options`] and [`connect_options`].
///
/// The pool keeps the credentials it starts with. Call [`crate::refresh_credentials`] to
/// follow rotated ones.
///
/// Query through [`crate::acquire`] and [`crate::begin`] so the pool
/// acquisition metrics record every checkout.
///
/// # Errors
///
/// Returns the [`sqlx::Error`] from [`connect_options`] or the initial connection.
pub async fn connect_pool(config: &DatabaseConfig) -> Result<PgPool, sqlx::Error> {
    pool_options(config)
        .connect_with(connect_options(config)?)
        .await
}

/// Like [`connect_pool`], but opens connections on first use.
///
/// # Errors
///
/// Returns the [`sqlx::Error`] from [`connect_options`].
pub fn connect_pool_lazy(config: &DatabaseConfig) -> Result<PgPool, sqlx::Error> {
    Ok(pool_options(config).connect_lazy_with(connect_options(config)?))
}

fn milliseconds(duration: Duration) -> String {
    format!("{}ms", duration.as_millis())
}

#[cfg(test)]
mod tests;
