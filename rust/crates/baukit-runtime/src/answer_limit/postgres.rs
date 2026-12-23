use std::time::Duration;

use sqlx::{Connection as _, PgConnection, Postgres, Transaction};

/// The server ends a statement at most this long before the caller stops waiting.
const SERVER_LEAD: Duration = Duration::from_secs(5);

/// Lowers the limits of the connection to `$1` milliseconds until the transaction ends. `0` is no
/// limit.
const LIMIT_TRANSACTION_SQL: &str = "\
    SELECT set_config(name, (extract(epoch FROM least(\
        nullif(current_setting(name)::interval, '0'), $1 * interval '1 millisecond'\
    )) * 1000)::bigint::text, true) \
    FROM unnest(ARRAY['statement_timeout', 'idle_in_transaction_session_timeout']) AS name";

/// A session that a cut leaves inside its transaction ends too, so its row locks do not outlive the
/// limit.
pub(super) async fn begin(
    connection: &mut PgConnection,
    limit: Duration,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let server_limit = limit.saturating_sub(SERVER_LEAD.min(limit / 5));
    let milliseconds = i32::try_from(server_limit.as_millis())
        .unwrap_or(i32::MAX)
        .max(1);
    let mut transaction = connection.begin().await?;
    sqlx::query(LIMIT_TRANSACTION_SQL)
        .bind(milliseconds)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}
