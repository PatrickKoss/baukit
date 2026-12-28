use std::collections::BTreeMap;

use baukit_core::{error_text::error_without_values, savepoint::Savepoint};
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::{
    KeyRingStore, ManagedKeyError, ManagedKeys, PostgresKeyRingStep, PostgresKeyRingStore,
    ResealBatch, RingKeys, RowWriteError, SealedRows,
};
use crate::{
    CredentialSecrets, CredentialVault, CredentialVaultError, CredentialVersion, EncryptedField,
    Replacement, SealedCredentials, StoredCredentials, VersionedCredentialVault,
};

const FOREIGN_KEY: &str = "baukit_credentials_data_key";
const STORE_SQL: &str = "INSERT INTO baukit_credentials AS stored (scope_id, owner_id, record_id, ring, key_version, field_names, ciphertexts, nonces) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (scope_id) DO UPDATE SET record_id = EXCLUDED.record_id, ring = EXCLUDED.ring, key_version = EXCLUDED.key_version, field_names = EXCLUDED.field_names, ciphertexts = EXCLUDED.ciphertexts, nonces = EXCLUDED.nonces WHERE stored.owner_id = EXCLUDED.owner_id";
const REPLACE_SQL: &str = "UPDATE baukit_credentials SET record_id = $4, key_version = $5, field_names = $6, ciphertexts = $7, nonces = $8 WHERE owner_id = $1 AND scope_id = $2 AND record_id = $3 AND ring = $9";
const LOAD_SQL: &str = "SELECT scope_id, record_id, key_version, field_names, ciphertexts, nonces FROM baukit_credentials WHERE owner_id = $1 AND scope_id = $2 AND ring = $3";
const DELETE_SQL: &str =
    "DELETE FROM baukit_credentials WHERE owner_id = $1 AND scope_id = $2 AND ring = $3";
const DELETE_OWNER_SQL: &str = "DELETE FROM baukit_credentials WHERE owner_id = $1";
const COUNT_SQL: &str =
    "SELECT key_version, count(*) FROM baukit_credentials WHERE ring = $1 GROUP BY key_version";
const BATCH_SQL: &str = "SELECT owner_id, scope_id, record_id, key_version, field_names, ciphertexts, nonces FROM baukit_credentials WHERE ring = $1 AND key_version < $2 AND scope_id > $3 ORDER BY scope_id LIMIT $4 FOR UPDATE SKIP LOCKED";
const RESEAL_SQL: &str = "UPDATE baukit_credentials SET record_id = $4, key_version = $5, field_names = $6, ciphertexts = $7, nonces = $8 WHERE owner_id = $1 AND scope_id = $2 AND record_id = $3";

/// [`CredentialVault`] on the table of [`CREDENTIALS_MIGRATION_SQL`](super::CREDENTIALS_MIGRATION_SQL),
/// sealed by one ring.
///
/// It is also the [`SealedRows`] of that ring, so a [`KeyRotation`](super::KeyRotation) takes a
/// clone of it. The first store of a scope makes its caller the owner. A product whose scopes
/// already belong to someone checks that before it stores, or implements the port on its own table.
///
/// Each record is sealed for its owner. After a change of `owner_id` in the table it does not open,
/// so a credential moves to another owner only through a load, a delete and a new store.
///
/// # Erasure
///
/// An erasure deletes the credentials with [`erase_owner_credentials`]. [`CredentialVault::store`]
/// runs on the pool and does not know whether the owner is still there, so a token refresh that
/// ends after the erasure stores a working credential of the erased person. Three things stop it:
///
/// - The product adds a foreign key from `owner_id` to its owner table with `ON DELETE CASCADE`,
///   as the header of the migration says. A late store then fails.
/// - A refresh stores with [`VersionedCredentialVault::replace_version`], which never creates a row.
/// - A write that knows its transaction uses [`Self::store_in`] in one that checks the erasure
///   fence first. `docs/guide/privacy.md` in the baukit repository shows a refresh job.
pub struct PostgresCredentialVault<K = PostgresKeyRingStore> {
    pool: PgPool,
    keys: ManagedKeys<K>,
}

impl<K> Clone for PostgresCredentialVault<K> {
    fn clone(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            keys: self.keys.clone(),
        }
    }
}

impl<K> PostgresCredentialVault<K> {
    /// Uses `pool`, which has to reach the server that also holds the ring of `keys`.
    #[must_use]
    pub const fn new(pool: PgPool, keys: ManagedKeys<K>) -> Self {
        Self { pool, keys }
    }
}

type Columns = (Uuid, Uuid, i32, Vec<String>, Vec<Vec<u8>>, Vec<Vec<u8>>);
type OwnedColumns = (
    Uuid,
    Uuid,
    Uuid,
    i32,
    Vec<String>,
    Vec<Vec<u8>>,
    Vec<Vec<u8>>,
);

fn record(
    (scope_id, record_id, key_version, names, ciphertexts, nonces): Columns,
) -> SealedCredentials {
    let sealed = ciphertexts
        .into_iter()
        .zip(nonces)
        .map(|(ciphertext, nonce)| EncryptedField { ciphertext, nonce });
    SealedCredentials {
        scope_id,
        record_id,
        fields: names.into_iter().zip(sealed).collect(),
        key_version,
    }
}

/// The three arrays of a record, in the order of the field names.
type FieldArrays<'a> = (Vec<&'a str>, Vec<&'a [u8]>, Vec<&'a [u8]>);

fn arrays(fields: &BTreeMap<String, EncryptedField>) -> FieldArrays<'_> {
    (
        fields.keys().map(String::as_str).collect(),
        fields
            .values()
            .map(|field| field.ciphertext.as_slice())
            .collect(),
        fields
            .values()
            .map(|field| field.nonce.as_slice())
            .collect(),
    )
}

/// Deletes every credential of `owner_id`, of all rings, in the transaction of `connection`, and
/// returns how many there were. Call it in the product's erasure.
///
/// # Errors
///
/// The database error.
pub async fn erase_owner_credentials(
    connection: &mut PgConnection,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error> {
    sqlx::query(DELETE_OWNER_SQL)
        .bind(owner_id)
        .execute(connection)
        .await
        .map(|done| done.rows_affected())
}

impl<K: KeyRingStore + 'static> PostgresCredentialVault<K> {
    /// [`CredentialVault::store`] in the transaction of `connection`, which the caller commits.
    ///
    /// Call [`ManagedKeys::active_keys`] before you open the transaction. The first store of a
    /// process otherwise reads the keys on a second connection while the transaction holds one.
    ///
    /// # Errors
    ///
    /// As [`CredentialVault::store`]. The transaction stays usable when the foreign key of the
    /// data key refused an attempt.
    pub async fn store_in(
        &self,
        connection: &mut PgConnection,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        let connection = Mutex::new(connection);
        let stored = self
            .keys
            .store_row(async |keys| {
                let sealed = match keys.cipher().seal_record_for(owner_id, scope_id, secrets) {
                    Ok(sealed) => sealed,
                    Err(error) => return Ok(Err(error)),
                };
                let mut connection = connection.lock().await;
                let mut attempt = Savepoint::open(&mut connection).await.map_err(other)?;
                let stored = self.write(attempt.connection(), owner_id, &sealed).await;
                attempt.close(stored, other).await.map(Ok)
            })
            .await
            .map_err(storage)??;
        owned(stored)
    }

    async fn write<'c>(
        &self,
        connection: impl PgExecutor<'c>,
        owner_id: Uuid,
        sealed: &SealedCredentials,
    ) -> Result<u64, RowWriteError> {
        let (names, ciphertexts, nonces) = arrays(&sealed.fields);
        sqlx::query(STORE_SQL)
            .bind(sealed.scope_id)
            .bind(owner_id)
            .bind(sealed.record_id)
            .bind(self.keys.ring().as_str())
            .bind(sealed.key_version)
            .bind(names)
            .bind(ciphertexts)
            .bind(nonces)
            .execute(connection)
            .await
            .map(|done| done.rows_affected())
            .map_err(|error| RowWriteError::from_database(error, FOREIGN_KEY))
    }

    async fn write_version(
        &self,
        owner_id: Uuid,
        version: CredentialVersion,
        sealed: &SealedCredentials,
    ) -> Result<Replacement, RowWriteError> {
        let (names, ciphertexts, nonces) = arrays(&sealed.fields);
        let written = sqlx::query(REPLACE_SQL)
            .bind(owner_id)
            .bind(sealed.scope_id)
            .bind(version.stored())
            .bind(sealed.record_id)
            .bind(sealed.key_version)
            .bind(names)
            .bind(ciphertexts)
            .bind(nonces)
            .bind(self.keys.ring().as_str())
            .execute(&self.pool)
            .await
            .map_err(|error| RowWriteError::from_database(error, FOREIGN_KEY))?;
        Ok(match written.rows_affected() {
            0 => Replacement::Stale,
            _ => Replacement::Replaced(CredentialVersion::from_stored(Some(sealed.record_id))),
        })
    }

    async fn read(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<Option<SealedCredentials>, super::BoxError> {
        let found: Option<Columns> = sqlx::query_as(LOAD_SQL)
            .bind(owner_id)
            .bind(scope_id)
            .bind(self.keys.ring().as_str())
            .fetch_optional(&self.pool)
            .await?;
        Ok(found.map(record))
    }
}

impl<K: KeyRingStore + 'static> CredentialVault for PostgresCredentialVault<K> {
    async fn store(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        secrets: &CredentialSecrets,
    ) -> Result<(), CredentialVaultError> {
        let stored = self
            .keys
            .store_row(async |keys| {
                match keys.cipher().seal_record_for(owner_id, scope_id, secrets) {
                    Ok(sealed) => self.write(&self.pool, owner_id, &sealed).await.map(Ok),
                    Err(error) => Ok(Err(error)),
                }
            })
            .await
            .map_err(storage)??;
        owned(stored)
    }

    async fn load(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<CredentialSecrets, CredentialVaultError> {
        let stored = self.load_version(owner_id, scope_id).await?;
        Ok(stored.secrets)
    }

    async fn delete(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), CredentialVaultError> {
        let deleted = sqlx::query(DELETE_SQL)
            .bind(owner_id)
            .bind(scope_id)
            .bind(self.keys.ring().as_str())
            .execute(&self.pool)
            .await
            .map_err(|error| storage(error.into()))?;
        owned(deleted.rows_affected())
    }
}

impl<K: KeyRingStore + 'static> VersionedCredentialVault for PostgresCredentialVault<K> {
    async fn load_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
    ) -> Result<StoredCredentials, CredentialVaultError> {
        let (sealed, keys) = self
            .keys
            .open_row(
                || self.read(owner_id, scope_id),
                |sealed| sealed.key_version,
            )
            .await
            .map_err(storage)?
            .ok_or(CredentialVaultError::NotFound)?;
        Ok(StoredCredentials {
            version: CredentialVersion::from_stored(Some(sealed.record_id)),
            secrets: keys.cipher().open_record_for(owner_id, &sealed)?,
        })
    }

    async fn replace_version(
        &self,
        owner_id: Uuid,
        scope_id: Uuid,
        version: CredentialVersion,
        secrets: &CredentialSecrets,
    ) -> Result<Replacement, CredentialVaultError> {
        self.keys
            .store_row(async |keys| {
                match keys.cipher().seal_record_for(owner_id, scope_id, secrets) {
                    Ok(sealed) => self.write_version(owner_id, version, &sealed).await.map(Ok),
                    Err(error) => Ok(Err(error)),
                }
            })
            .await
            .map_err(storage)?
    }
}

fn other(error: sqlx::Error) -> RowWriteError {
    RowWriteError::Other(Box::new(error))
}

fn owned(rows: u64) -> Result<(), CredentialVaultError> {
    if rows == 0 {
        return Err(CredentialVaultError::NotFound);
    }
    Ok(())
}

fn storage(error: ManagedKeyError) -> CredentialVaultError {
    CredentialVaultError::Storage(match error {
        ManagedKeyError::Storage(source) => error_without_values(source.as_ref()),
        other => error_without_values(&other),
    })
}

impl<K: KeyRingStore> SealedRows<PostgresKeyRingStep> for PostgresCredentialVault<K> {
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
        let rows: Vec<OwnedColumns> = sqlx::query_as(BATCH_SQL)
            .bind(keys.ring().as_str())
            .bind(keys.active_version())
            .bind(after.copied().unwrap_or_default())
            .bind(i64::from(limit))
            .fetch_all(step.connection())
            .await?;
        let mut batch = ResealBatch::after_rows(&rows, limit, |(_, scope_id, ..)| *scope_id);
        for (owner_id, scope_id, record_id, version, names, ciphertexts, nonces) in rows {
            let read = record((scope_id, record_id, version, names, ciphertexts, nonces));
            let Some(sealed) = keys.seal_again_for(owner_id, &read)? else {
                batch.unopenable += 1;
                continue;
            };
            let (names, ciphertexts, nonces) = arrays(&sealed.fields);
            let written = sqlx::query(RESEAL_SQL)
                .bind(owner_id)
                .bind(scope_id)
                .bind(record_id)
                .bind(sealed.record_id)
                .bind(sealed.key_version)
                .bind(names)
                .bind(ciphertexts)
                .bind(nonces)
                .execute(step.connection())
                .await?;
            batch.resealed += written.rows_affected();
        }
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::{ManagedKeyError, storage};

    #[test]
    fn a_storage_error_has_the_sqlstate_and_no_value_of_a_row() {
        let rejected = baukit_test::rejected_value_error("a private note");
        assert_eq!(
            storage(ManagedKeyError::Storage(Box::new(rejected))).to_string(),
            "credential storage failed: SQLSTATE 22P02"
        );
    }
}
