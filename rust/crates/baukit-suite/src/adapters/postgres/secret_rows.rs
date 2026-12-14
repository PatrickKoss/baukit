use std::collections::BTreeMap;

use baukit_credential_vault::managed::{
    ManagedKeyError, PostgresKeyRingStep, ResealBatch, RingKeys, SealedRows,
};
use uuid::Uuid;

use crate::{
    domain::EncryptedPayload,
    secrets::{LINK_SECRET, PKCE_VERIFIER, seal_again},
};

const COUNT_SQL: &str = "SELECT key_version, count(*) FROM (
    SELECT secret_key_version AS key_version FROM suite_links WHERE secret_ring = $1
    UNION ALL
    SELECT verifier_key_version FROM suite_link_requests WHERE verifier_ring = $1
    UNION ALL
    SELECT secret_key_version FROM suite_link_requests WHERE secret_ring = $1
) AS sealed GROUP BY key_version";

/// The name of the key ring of the suite secrets, for
/// [`RingName::new`](baukit_credential_vault::managed::RingName::new).
///
/// Every sealed row stores the name of its ring. A product whose rows name another ring keeps that
/// name, because [`SuiteSecretRows`] counts and seals only the rows of the ring that rotates.
pub const SUITE_SECRET_RING: &str = "suite";

/// The [`SealedRows`] of `suite_links` and `suite_link_requests`, for the
/// [`KeyRotation`](baukit_credential_vault::managed::KeyRotation) of the suite ring.
#[derive(Clone, Copy, Debug, Default)]
pub struct SuiteSecretRows;

/// One sealed secret of the suite tables. The row id is also the vault scope of the secret.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuiteSecretKind {
    Link,
    RequestVerifier,
    RequestSecret,
}

impl SuiteSecretKind {
    const fn next(self) -> Option<Self> {
        match self {
            Self::Link => Some(Self::RequestVerifier),
            Self::RequestVerifier => Some(Self::RequestSecret),
            Self::RequestSecret => None,
        }
    }

    const fn field(self) -> &'static str {
        match self {
            Self::Link | Self::RequestSecret => LINK_SECRET,
            Self::RequestVerifier => PKCE_VERIFIER,
        }
    }

    const fn batch_sql(self) -> &'static str {
        match self {
            Self::Link => {
                "SELECT id, secret_ciphertext AS ciphertext, secret_nonce AS nonce, secret_ring AS ring, secret_key_version AS key_version, secret_record_id AS record_id FROM suite_links WHERE secret_ring = $1 AND secret_key_version < $2 AND id > $3 ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED"
            }
            Self::RequestVerifier => {
                "SELECT id, verifier_ciphertext AS ciphertext, verifier_nonce AS nonce, verifier_ring AS ring, verifier_key_version AS key_version, verifier_record_id AS record_id FROM suite_link_requests WHERE verifier_ring = $1 AND verifier_key_version < $2 AND id > $3 ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED"
            }
            Self::RequestSecret => {
                "SELECT id, secret_ciphertext AS ciphertext, secret_nonce AS nonce, secret_ring AS ring, secret_key_version AS key_version, secret_record_id AS record_id FROM suite_link_requests WHERE secret_ring = $1 AND secret_key_version < $2 AND id > $3 ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED"
            }
        }
    }

    const fn reseal_sql(self) -> &'static str {
        match self {
            Self::Link => {
                "UPDATE suite_links SET secret_ciphertext = $2, secret_nonce = $3, secret_key_version = $4, secret_record_id = $5 WHERE id = $1"
            }
            Self::RequestVerifier => {
                "UPDATE suite_link_requests SET verifier_ciphertext = $2, verifier_nonce = $3, verifier_key_version = $4, verifier_record_id = $5 WHERE id = $1"
            }
            Self::RequestSecret => {
                "UPDATE suite_link_requests SET secret_ciphertext = $2, secret_nonce = $3, secret_key_version = $4, secret_record_id = $5 WHERE id = $1"
            }
        }
    }
}

#[derive(sqlx::FromRow)]
struct SealedSecret {
    id: Uuid,
    ciphertext: Vec<u8>,
    nonce: Vec<u8>,
    ring: String,
    key_version: i32,
    record_id: Uuid,
}

impl SealedRows<PostgresKeyRingStep> for SuiteSecretRows {
    type Cursor = (SuiteSecretKind, Uuid);

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        step.count_rows(COUNT_SQL).await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&Self::Cursor>,
        limit: u32,
    ) -> Result<ResealBatch<Self::Cursor>, ManagedKeyError> {
        let (kind, id) = after
            .copied()
            .unwrap_or((SuiteSecretKind::Link, Uuid::nil()));
        let rows: Vec<SealedSecret> = sqlx::query_as(kind.batch_sql())
            .bind(keys.ring().as_str())
            .bind(keys.active_version())
            .bind(id)
            .bind(i64::from(limit))
            .fetch_all(step.connection())
            .await?;
        let mut batch = ResealBatch::after_rows(&rows, limit, |row| (kind, row.id));
        if batch.next.is_none() {
            batch.next = kind.next().map(|next| (next, Uuid::nil()));
        }
        for row in rows {
            let payload = EncryptedPayload {
                ciphertext: row.ciphertext,
                nonce: row.nonce,
                ring: row.ring,
                key_version: row.key_version,
                record_id: row.record_id,
            };
            let Some(sealed) = seal_again(keys, row.id, kind.field(), &payload)? else {
                batch.unopenable += 1;
                continue;
            };
            sqlx::query(kind.reseal_sql())
                .bind(row.id)
                .bind(sealed.ciphertext)
                .bind(sealed.nonce)
                .bind(sealed.key_version)
                .bind(sealed.record_id)
                .execute(step.connection())
                .await?;
            batch.resealed += 1;
        }
        Ok(batch)
    }
}
