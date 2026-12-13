use baukit_core::maintenance::PurgeError;
use sqlx::PgPool;

use super::Tables;

impl Tables for PgPool {
    async fn has_table(&self, table: &str) -> Result<bool, PurgeError> {
        sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(self)
            .await
            .map_err(Into::into)
    }
}
