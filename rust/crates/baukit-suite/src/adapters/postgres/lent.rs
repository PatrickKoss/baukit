use baukit_core::savepoint::require_open_transaction;
use sqlx::PgConnection;

use super::storage;
use crate::ports::SuiteStoreError;

/// Fails when product code that borrowed `connection` ended or aborted the transaction on it.
pub(crate) async fn require_open(connection: &mut PgConnection) -> Result<(), SuiteStoreError> {
    require_open_transaction(connection).await.map_err(storage)
}
