use std::collections::BTreeMap;

use baukit_credential_vault::managed::{
    ManagedKeyError, PostgresKeyRingStep, ResealBatch, RingKeys, SealedRows,
};
use uuid::Uuid;

use super::crypto::{self, SealedTokens};

const COUNT_SQL: &str = "SELECT key_version, count(*) FROM baukit_auth_browser_sessions WHERE ring = $1 GROUP BY key_version";
const BATCH_SQL: &str = "SELECT id, subject, key_version, record_id, refresh_token, id_token, grace_access_token FROM baukit_auth_browser_sessions WHERE ring = $1 AND key_version < $2 AND id > $3 ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED";
const RESEAL_SQL: &str = "UPDATE baukit_auth_browser_sessions SET key_version = $2, record_id = $3, refresh_token = $4, id_token = $5, grace_access_token = $6 WHERE id = $1";

/// The [`SealedRows`] of `baukit_auth_browser_sessions`, for the
/// [`KeyRotation`](baukit_credential_vault::managed::KeyRotation) of the session ring.
#[derive(Clone, Copy, Debug, Default)]
pub struct BrowserSessionRows;

#[derive(sqlx::FromRow)]
struct SealedSession {
    id: Uuid,
    subject: String,
    key_version: i32,
    record_id: Uuid,
    refresh_token: Vec<u8>,
    id_token: Option<Vec<u8>>,
    grace_access_token: Option<Vec<u8>>,
}

impl SealedRows<PostgresKeyRingStep> for BrowserSessionRows {
    type Cursor = Uuid;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        step.count_rows(COUNT_SQL).await
    }

    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&Uuid>,
        limit: u32,
    ) -> Result<ResealBatch<Uuid>, ManagedKeyError> {
        let rows: Vec<SealedSession> = sqlx::query_as(BATCH_SQL)
            .bind(keys.ring().as_str())
            .bind(keys.active_version())
            .bind(after.copied().unwrap_or_default())
            .bind(i64::from(limit))
            .fetch_all(step.connection())
            .await?;
        let mut batch = ResealBatch::after_rows(&rows, limit, |row| row.id);
        for row in rows {
            let tokens = SealedTokens {
                key_version: row.key_version,
                record_id: row.record_id,
                refresh_token: row.refresh_token,
                id_token: row.id_token,
                grace_access_token: row.grace_access_token,
            };
            let Some(sealed) = crypto::seal_again(keys, row.id, &row.subject, &tokens)? else {
                batch.unopenable += 1;
                continue;
            };
            sqlx::query(RESEAL_SQL)
                .bind(row.id)
                .bind(sealed.key_version)
                .bind(sealed.record_id)
                .bind(sealed.refresh_token)
                .bind(sealed.id_token)
                .bind(sealed.grace_access_token)
                .execute(step.connection())
                .await?;
            batch.resealed += 1;
        }
        Ok(batch)
    }
}
