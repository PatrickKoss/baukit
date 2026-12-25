use baukit_core::{
    error_text::database_error_without_values,
    savepoint::{lend_transaction, take_back_transaction},
};
use sqlx::PgConnection;

use super::storage;
use crate::ports::SuiteStoreError;

/// Marks the transaction on `connection` before product code borrows it.
pub(crate) async fn lend(connection: &mut PgConnection) -> Result<(), SuiteStoreError> {
    lend_transaction(connection).await.map_err(storage)
}

/// Fails when `hook`, the product code that borrowed `connection`, ended or aborted the transaction.
pub(crate) async fn take_back(
    connection: &mut PgConnection,
    hook: &'static str,
) -> Result<(), SuiteStoreError> {
    take_back_transaction(connection)
        .await
        .inspect_err(warn_of(hook))
        .map_err(storage)
}

/// Logs the name of a product call that left a transaction which cannot commit. The error itself has
/// no name, and the callers of this crate hide its text.
pub(crate) fn warn_of(hook: &'static str) -> impl FnOnce(&sqlx::Error) {
    move |error| {
        tracing::warn!(
            hook,
            error = database_error_without_values(error),
            "a hook left a transaction that cannot commit"
        );
    }
}
