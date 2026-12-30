use baukit_trace::{TraceError, database::create_events_table};
use sqlx::PgConnection;

use crate::postgres::PostgresTestError;

use super::{PostgresAppRole, execute};

/// Creates `baukit_trace_events` with the login of the migrations, because `role` may not.
pub(super) async fn create(
    migrator: &mut PgConnection,
    role: &PostgresAppRole,
) -> Result<(), PostgresTestError> {
    create_events_table(&mut *migrator)
        .await
        .map_err(|error| match error {
            TraceError::Database(error) => PostgresTestError::Setup(error),
            other => PostgresTestError::Setup(sqlx::Error::AnyDriverError(other.into())),
        })?;
    execute(
        migrator,
        format!(
            "GRANT SELECT, INSERT ON baukit_trace_events TO \"{}\"",
            role.name
        ),
    )
    .await
}
