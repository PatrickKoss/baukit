//! PostgreSQL connects that wait for the server during startup.

use std::time::Duration;

use baukit_config::DatabaseConfig;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use baukit_resilience::startup::{
    RetryAttempt, StartupConnected, StartupError, retry_within_reporting,
};

use crate::{
    postgres_credentials::LoginSource,
    postgres_pool::{connect_options, pool_options},
};

const DEPENDENCY: &str = "postgres";
const MIGRATION_CONNECTIONS: u32 = 1;
const TOO_MANY_CONNECTIONS: &str = "53300";
const CANNOT_CONNECT_NOW: &str = "57P03";
const ADMIN_SHUTDOWN: &str = "57P01";
/// Servers before PostgreSQL 16 know no `SET` privilege on a role, only membership.
const ACT_AS_DATABASE_OWNER: &str = "
    SELECT set_config('role', owner.rolname, false)
    FROM pg_database
    JOIN pg_roles AS owner ON owner.oid = pg_database.datdba
    JOIN pg_roles AS login ON login.rolname = session_user
    WHERE pg_database.datname = current_database()
      AND owner.oid <> login.oid
      AND NOT login.rolsuper
      AND pg_has_role(
            login.oid,
            owner.oid,
            CASE WHEN current_setting('server_version_num')::int >= 160000 THEN 'SET' ELSE 'MEMBER' END
          )";

/// Connects a pool like [`crate::connect_pool`], retrying transient failures
/// within `budget`.
///
/// Pass `BaukitConfig::startup.budget`. Retries connection refusals, DNS and
/// other I/O errors, pool timeouts, and the server codes `57P03`
/// (`cannot_connect_now`), `57P01` (`admin_shutdown`) and `53300`
/// (`too_many_connections`). Bad credentials, a missing database, TLS and URL
/// errors fail at once. Each attempt uses the current credentials.
///
/// The pool keeps the credentials of its first connection. Call
/// [`crate::refresh_credentials`] to follow rotated ones.
///
/// # Errors
///
/// [`StartupError::Permanent`] for a non-transient error and
/// [`StartupError::BudgetExhausted`] when the server stays unreachable.
pub async fn connect_with_backoff(
    config: &DatabaseConfig,
    budget: Duration,
) -> Result<PgPool, StartupError<sqlx::Error>> {
    let pool = pool_options(config);
    retry_within_reporting(
        DEPENDENCY,
        budget,
        is_transient_connect_error,
        log_retry,
        log_connected,
        || async { pool.clone().connect_with(connect_options(config)?).await },
    )
    .await
}

/// Connects a single-connection pool for a migration binary, retrying like
/// [`connect_with_backoff`].
///
/// The session keeps the configured `lock_timeout` and turns
/// `statement_timeout` and `idle_in_transaction_session_timeout` off, also
/// when the role or the database sets them, so a long migration step is not
/// cancelled at the request-sized limit.
///
/// When another role owns the database and the login may act as it, the
/// session does, as after `SET ROLE`. Two logins that take turns then create
/// objects with one owner. A superuser stays itself. Use a direct connection:
/// a pooler in transaction mode spreads the session over several server
/// connections.
///
/// # Errors
///
/// The errors of [`connect_with_backoff`].
pub async fn connect_for_migrations(
    config: &DatabaseConfig,
    budget: Duration,
) -> Result<PgPool, StartupError<sqlx::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(MIGRATION_CONNECTIONS)
        .min_connections(0)
        .acquire_timeout(config.acquire_timeout)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(ACT_AS_DATABASE_OWNER)
                    .execute(connection)
                    .await
                    .map(drop)
            })
        });
    retry_within_reporting(
        DEPENDENCY,
        budget,
        is_transient_connect_error,
        log_retry,
        log_connected,
        || async {
            pool.clone()
                .connect_with(migration_connect_options(config)?)
                .await
        },
    )
    .await
}

/// Returns `true` when a connect error may clear up by waiting.
#[must_use]
pub fn is_transient_connect_error(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Database(database) => database.code().is_some_and(|code| {
            [TOO_MANY_CONNECTIONS, CANNOT_CONNECT_NOW, ADMIN_SHUTDOWN].contains(&code.as_ref())
        }),
        _ => false,
    }
}

fn log_retry(retry: &RetryAttempt<'_, sqlx::Error>) {
    let delay_ms = u64::try_from(retry.delay.as_millis()).unwrap_or(u64::MAX);
    let elapsed_ms = u64::try_from(retry.elapsed.as_millis()).unwrap_or(u64::MAX);
    if retry.within_grace() {
        tracing::debug!(
            dependency = retry.dependency,
            attempt = retry.attempt,
            delay_ms,
            elapsed_ms,
            error = %retry.error,
            "dependency unavailable at startup, retrying"
        );
    } else {
        tracing::warn!(
            dependency = retry.dependency,
            attempt = retry.attempt,
            delay_ms,
            elapsed_ms,
            error = %retry.error,
            "dependency unavailable at startup, retrying"
        );
    }
}

fn log_connected(connected: &StartupConnected) {
    tracing::info!(
        dependency = connected.dependency,
        attempts = connected.attempts,
        elapsed_s = connected.elapsed.as_secs_f64(),
        "connected after {} attempts in {:.2} s",
        connected.attempts,
        connected.elapsed.as_secs_f64()
    );
}

fn migration_connect_options(config: &DatabaseConfig) -> Result<PgConnectOptions, sqlx::Error> {
    let options = LoginSource::new(config)?.options()?;
    Ok(options.options([
        (
            "lock_timeout",
            format!("{}ms", config.lock_timeout.as_millis()),
        ),
        ("statement_timeout", "0".to_owned()),
        ("idle_in_transaction_session_timeout", "0".to_owned()),
    ]))
}

#[cfg(test)]
#[path = "postgres_startup/tests.rs"]
mod tests;
