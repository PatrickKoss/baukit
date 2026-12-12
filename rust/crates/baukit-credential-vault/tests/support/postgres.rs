use std::{collections::BTreeMap, path::PathBuf};

use baukit_credential_vault::{
    EncryptedCredentials, EncryptedField,
    managed::{
        BoxError, ManagedKeyError, PostgresKeyRingStep, ResealBatch, RingKeys, RingName,
        RowWriteError, SealedRows,
    },
};
use baukit_test::PostgresTestContainer;
use sqlx::PgPool;
use uuid::Uuid;

pub type TestError = Box<dyn std::error::Error + Send + Sync>;

const FOREIGN_KEY: &str = "sealed_rows_data_key";
const TABLE_SQL: &str = "CREATE TABLE sealed_rows (
    id text PRIMARY KEY,
    ring text NOT NULL,
    key_version integer NOT NULL,
    scope_id uuid NOT NULL,
    ciphertext bytea NOT NULL,
    nonce bytea NOT NULL,
    CONSTRAINT sealed_rows_data_key FOREIGN KEY (ring, key_version)
        REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT
)";
const PUT_SQL: &str = "INSERT INTO sealed_rows (id, ring, key_version, scope_id, ciphertext, nonce) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (id) DO UPDATE SET key_version = EXCLUDED.key_version, scope_id = EXCLUDED.scope_id, ciphertext = EXCLUDED.ciphertext, nonce = EXCLUDED.nonce";
const SELECT_SQL: &str = "SELECT id, key_version, scope_id, ciphertext, nonce FROM sealed_rows WHERE ring = $1 AND id = $2";
const BATCH_SQL: &str = "SELECT id, key_version, scope_id, ciphertext, nonce FROM sealed_rows WHERE ring = $1 AND key_version < $2 AND id > $3 ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED";
const RESEAL_SQL: &str =
    "UPDATE sealed_rows SET key_version = $2, ciphertext = $3, nonce = $4 WHERE id = $1";
const COUNT_SQL: &str =
    "SELECT key_version, count(*) FROM sealed_rows WHERE ring = $1 GROUP BY key_version";

/// A migrated database with one table that a ring seals.
pub async fn postgres() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::query(TABLE_SQL).execute(&pool).await?;
    Ok((fixture, pool))
}

#[derive(Clone)]
pub struct PostgresRows {
    pub pool: PgPool,
    pub ring: RingName,
}

type Columns = (String, i32, Uuid, Vec<u8>, Vec<u8>);

fn row((id, key_version, scope_id, ciphertext, nonce): Columns) -> (String, EncryptedCredentials) {
    let field = EncryptedField { ciphertext, nonce };
    let sealed = EncryptedCredentials {
        scope_id,
        fields: BTreeMap::from([("token".to_owned(), field)]),
        key_version,
    };
    (id, sealed)
}

impl PostgresRows {
    pub async fn put(&self, id: &str, row: EncryptedCredentials) -> Result<(), RowWriteError> {
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(|error| RowWriteError::Other(Box::new(error)))?;
        self.put_on(&mut connection, id, &row).await
    }

    pub async fn put_on(
        &self,
        connection: &mut sqlx::PgConnection,
        id: &str,
        row: &EncryptedCredentials,
    ) -> Result<(), RowWriteError> {
        let field = &row.fields["token"];
        sqlx::query(PUT_SQL)
            .bind(id)
            .bind(self.ring.as_str())
            .bind(row.key_version)
            .bind(row.scope_id)
            .bind(&field.ciphertext)
            .bind(&field.nonce)
            .execute(connection)
            .await
            .map(drop)
            .map_err(|error| RowWriteError::from_database(error, FOREIGN_KEY))
    }

    pub async fn get(&self, id: &str) -> Result<Option<EncryptedCredentials>, BoxError> {
        let found: Option<Columns> = sqlx::query_as(SELECT_SQL)
            .bind(self.ring.as_str())
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(found.map(|columns| row(columns).1))
    }
}

impl SealedRows<PostgresKeyRingStep> for PostgresRows {
    type Cursor = String;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        let counts: Vec<(i32, i64)> = sqlx::query_as(COUNT_SQL)
            .bind(self.ring.as_str())
            .fetch_all(step.connection())
            .await?;
        Ok(counts
            .into_iter()
            .map(|(version, rows)| (version, rows.unsigned_abs()))
            .collect())
    }

    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&String>,
        limit: u32,
    ) -> Result<ResealBatch<String>, ManagedKeyError> {
        let rows: Vec<Columns> = sqlx::query_as(BATCH_SQL)
            .bind(self.ring.as_str())
            .bind(keys.active_version())
            .bind(after.map_or("", String::as_str))
            .bind(i64::from(limit))
            .fetch_all(step.connection())
            .await?;
        let full = rows.len() == usize::try_from(limit).expect("a small batch");
        let mut batch = ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: rows.last().filter(|_| full).map(|(id, ..)| id.clone()),
        };
        for (id, sealed) in rows.into_iter().map(row) {
            let Ok(secrets) = keys.cipher().decrypt(&sealed) else {
                batch.unopenable += 1;
                continue;
            };
            let again = keys.cipher().encrypt(sealed.scope_id, &secrets)?;
            let field = &again.fields["token"];
            sqlx::query(RESEAL_SQL)
                .bind(&id)
                .bind(again.key_version)
                .bind(&field.ciphertext)
                .bind(&field.nonce)
                .execute(step.connection())
                .await?;
            batch.resealed += 1;
        }
        Ok(batch)
    }
}
