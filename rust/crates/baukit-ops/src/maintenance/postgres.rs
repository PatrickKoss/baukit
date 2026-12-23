use baukit_core::maintenance::PurgeError;
use baukit_runtime::answer_limit::{ANSWER_LIMIT, answered_on};
use sqlx::PgPool;

use super::Tables;

impl Tables for PgPool {
    async fn has_table(&self, table: &str) -> Result<bool, PurgeError> {
        let exists = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL").bind(table);
        answered_on(self, ANSWER_LIMIT, async |connection| {
            Ok(exists.fetch_one(connection).await?)
        })
        .await
    }
}
