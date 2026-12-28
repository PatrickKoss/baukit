use std::{collections::BTreeMap, time::Duration};

use baukit_core::{
    clock::Timestamp, error_text::database_error_without_values,
    savepoint::require_lent_transaction,
};
use baukit_runtime::answer_limit::{ANSWER_LIMIT, answered, answered_on};
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx as _};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::{
    DeleteOutcome, KeyRingStep, KeyRingStore, KeyState, ManagedKeyError, ManagedKeys, PassTime,
    RingKeys, RingName, RingState, RotationRequest, StoredKey,
};

const LOAD_SQL: &str = "SELECT version, state, wrapped_key, state_changed_at FROM baukit_data_keys WHERE ring = $1 ORDER BY version";
const REQUEST_SQL: &str = "UPDATE baukit_key_rings SET rotation_requested = true WHERE ring = $1";
const PREPARED_SQL: &str =
    "SELECT EXISTS (SELECT FROM baukit_data_keys WHERE ring = $1 AND state = 'prepared')";
const BEGIN_SQL: &str = "BEGIN ISOLATION LEVEL READ COMMITTED; SAVEPOINT baukit_lent";
const LIMITS_SQL: [&str; 3] = [
    "SET LOCAL lock_timeout = '10s'",
    "SET LOCAL statement_timeout = '30s'",
    "SET LOCAL idle_in_transaction_session_timeout = '30s'",
];
const LOCK_SQL: &str =
    "SELECT rotation_requested, root_key_since FROM baukit_key_rings WHERE ring = $1 FOR UPDATE";
const CREATE_RING_SQL: &str = "INSERT INTO baukit_key_rings (ring, root_key_since) VALUES ($1, coalesce($2, clock_timestamp())) ON CONFLICT (ring) DO NOTHING";
const CLOCK_SQL: &str = "SELECT clock_timestamp()";
const INSERT_SQL: &str = "INSERT INTO baukit_data_keys (ring, version, state, wrapped_key, state_changed_at) VALUES ($1, $2, $3, $4, $5)";
const CLEAR_REQUEST_SQL: &str =
    "UPDATE baukit_key_rings SET rotation_requested = false WHERE ring = $1";
const RETIRE_SQL: &str = "UPDATE baukit_data_keys SET state = 'retiring', state_changed_at = $2 WHERE ring = $1 AND state = 'active'";
const ACTIVATE_SQL: &str = "UPDATE baukit_data_keys SET state = 'active', state_changed_at = $3 WHERE ring = $1 AND version = $2 AND state = 'prepared'";
const REWRAP_SQL: &str =
    "UPDATE baukit_data_keys SET wrapped_key = $3 WHERE ring = $1 AND version = $2";
const ROOT_KEY_SINCE_SQL: &str = "UPDATE baukit_key_rings SET root_key_since = $2 WHERE ring = $1";
const DELETE_SQL: &str =
    "DELETE FROM baukit_data_keys WHERE ring = $1 AND version = $2 AND state = 'retiring'";

/// How long a read of the keys waits for its answer. The network may have dropped the connection.
const LOAD_LIMIT: Duration = Duration::from_secs(5);

type KeyColumns = (i32, String, Vec<u8>, SqlTimestamp);
type RingColumns = (bool, SqlTimestamp);

/// [`KeyRingStore`] on the tables of [`DATA_KEYS_MIGRATION_SQL`](super::DATA_KEYS_MIGRATION_SQL).
///
/// The role of the pool needs `SELECT`, `INSERT`, `UPDATE` and `DELETE` on both tables. The
/// statements work through a connection pooler in transaction mode.
#[derive(Clone, Debug)]
pub struct PostgresKeyRingStore {
    pool: PgPool,
    answer_limit: Duration,
}

impl PostgresKeyRingStore {
    /// Uses `pool`, which has to reach the server that also holds the sealed rows.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            answer_limit: ANSWER_LIMIT,
        }
    }

    #[cfg(test)]
    pub(super) const fn with_answer_limit(mut self, limit: Duration) -> Self {
        self.answer_limit = limit;
        self
    }

    async fn transaction(&self) -> Result<Transaction<'static, Postgres>, ManagedKeyError> {
        let mut transaction = self.pool.begin_with(BEGIN_SQL).await?;
        for sql in LIMITS_SQL {
            sqlx::query(sql).execute(&mut *transaction).await?;
        }
        Ok(transaction)
    }
}

impl ManagedKeys<PostgresKeyRingStore> {
    /// Every key of the ring as `connection` sees it now, for a lookup by keyed hash.
    ///
    /// Hash the value under each of [`RingKeys::versions`] and look the hashes up on the same
    /// connection. Nothing may commit a row between the two statements, or the lookup can miss it:
    /// hold the lock that the writers of the row take, or use one `REPEATABLE READ` snapshot. Write
    /// new rows with [`RingKeys::active_version`] of the keys this returned.
    ///
    /// It never takes a second connection, so it is safe inside a transaction.
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::NoActiveKey`] for a ring without keys,
    /// [`ManagedKeyError::UnopenableKey`] when no root key opens a key that rows may name, and
    /// [`ManagedKeyError::Storage`].
    pub async fn lookup_keys_on(
        &self,
        connection: &mut PgConnection,
    ) -> Result<RingKeys, ManagedKeyError> {
        let stored = load(connection, self.ring()).await?;
        self.open_for_lookup(&stored)
    }
}

/// A transaction that holds `FOR UPDATE` on the row of one ring.
#[derive(Debug)]
pub struct PostgresKeyRingStep {
    transaction: Transaction<'static, Postgres>,
    answer_limit: Duration,
    ring: RingName,
    rotation_requested: bool,
    root_key_since: Timestamp,
    now: Timestamp,
}

impl PostgresKeyRingStep {
    /// The connection of the transaction, for the adapters of
    /// [`SealedRows`](super::SealedRows) and [`KeyChangeLog`](super::KeyChangeLog).
    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.transaction
    }

    /// Runs `sql`, which takes the ring as `$1` and returns a key version and a row count in each
    /// row, for an adapter of [`SealedRows::count_by_version`](super::SealedRows::count_by_version).
    ///
    /// # Errors
    ///
    /// [`ManagedKeyError::Storage`] when the query fails.
    pub async fn count_rows(
        &mut self,
        sql: &'static str,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        let counts = sqlx::query_as(sql)
            .bind(self.ring.as_str())
            .fetch_all(&mut *self.transaction);
        let counts: Vec<(i32, i64)> = answered(self.answer_limit, counts).await?;
        Ok(counts
            .into_iter()
            .map(|(version, rows)| (version, rows.unsigned_abs()))
            .collect())
    }
}

impl KeyRingStore for PostgresKeyRingStore {
    type Step = PostgresKeyRingStep;

    async fn load(&self, ring: &RingName) -> Result<Vec<StoredKey>, ManagedKeyError> {
        answered_on(&self.pool, LOAD_LIMIT, async |connection| {
            load(connection, ring).await
        })
        .await
    }

    async fn request_rotation(
        &self,
        ring: &RingName,
    ) -> Result<Option<RotationRequest>, ManagedKeyError> {
        answered(self.answer_limit, async {
            let mut transaction = self.transaction().await?;
            let locked: Option<RingColumns> = sqlx::query_as(LOCK_SQL)
                .bind(ring.as_str())
                .fetch_optional(&mut *transaction)
                .await?;
            let Some((requested, _)) = locked else {
                return Ok(None);
            };
            let prepared: bool = sqlx::query_scalar(PREPARED_SQL)
                .bind(ring.as_str())
                .fetch_one(&mut *transaction)
                .await?;
            if requested || prepared {
                return Ok(Some(RotationRequest::AlreadyRunning));
            }
            sqlx::query(REQUEST_SQL)
                .bind(ring.as_str())
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            Ok(Some(RotationRequest::Accepted))
        })
        .await
    }

    async fn begin(
        &self,
        ring: &RingName,
        time: PassTime,
    ) -> Result<PostgresKeyRingStep, ManagedKeyError> {
        answered(self.answer_limit, async {
            let mut transaction = self.transaction().await?;
            let (rotation_requested, root_key_since) = lock(&mut transaction, ring, time).await?;
            let now = match time {
                PassTime::At(at) => at,
                PassTime::StoreClock => sqlx::query_scalar::<_, SqlTimestamp>(CLOCK_SQL)
                    .fetch_one(&mut *transaction)
                    .await?
                    .to_jiff(),
            };
            Ok(PostgresKeyRingStep {
                transaction,
                answer_limit: self.answer_limit,
                ring: ring.clone(),
                rotation_requested,
                root_key_since: root_key_since.to_jiff(),
                now,
            })
        })
        .await
    }
}

/// Locks the ring's row and returns it. Only the first start of a ring inserts the row.
async fn lock(
    connection: &mut PgConnection,
    ring: &RingName,
    time: PassTime,
) -> Result<RingColumns, ManagedKeyError> {
    let locked = sqlx::query_as(LOCK_SQL)
        .bind(ring.as_str())
        .fetch_optional(&mut *connection)
        .await?;
    if let Some(columns) = locked {
        return Ok(columns);
    }
    let created_at = match time {
        PassTime::At(at) => Some(at.to_sqlx()),
        PassTime::StoreClock => None,
    };
    sqlx::query(CREATE_RING_SQL)
        .bind(ring.as_str())
        .bind(created_at)
        .execute(&mut *connection)
        .await?;
    Ok(sqlx::query_as(LOCK_SQL)
        .bind(ring.as_str())
        .fetch_one(connection)
        .await?)
}

async fn load(
    connection: &mut PgConnection,
    ring: &RingName,
) -> Result<Vec<StoredKey>, ManagedKeyError> {
    let rows: Vec<KeyColumns> = sqlx::query_as(LOAD_SQL)
        .bind(ring.as_str())
        .fetch_all(connection)
        .await?;
    rows.into_iter().map(stored_key).collect()
}

fn stored_key((version, state, wrapped, at): KeyColumns) -> Result<StoredKey, ManagedKeyError> {
    let state = [KeyState::Prepared, KeyState::Active, KeyState::Retiring]
        .into_iter()
        .find(|known| known.as_str() == state)
        .ok_or_else(|| ManagedKeyError::Storage("a data key has an unknown state".into()))?;
    Ok(StoredKey {
        version,
        state,
        wrapped,
        state_changed_at: at.to_jiff(),
    })
}

impl KeyRingStep for PostgresKeyRingStep {
    async fn ring(&mut self) -> Result<RingState, ManagedKeyError> {
        Ok(RingState {
            rotation_requested: self.rotation_requested,
            root_key_since: self.root_key_since,
            keys: answered(self.answer_limit, load(&mut self.transaction, &self.ring)).await?,
            now: self.now,
        })
    }

    async fn insert_key(&mut self, key: &StoredKey) -> Result<(), ManagedKeyError> {
        answered(self.answer_limit, async {
            sqlx::query(INSERT_SQL)
                .bind(self.ring.as_str())
                .bind(key.version)
                .bind(key.state.as_str())
                .bind(key.wrapped.as_slice())
                .bind(key.state_changed_at.to_sqlx())
                .execute(&mut *self.transaction)
                .await?;
            if key.state == KeyState::Prepared {
                sqlx::query(CLEAR_REQUEST_SQL)
                    .bind(self.ring.as_str())
                    .execute(&mut *self.transaction)
                    .await?;
            }
            Ok(())
        })
        .await
    }

    async fn activate(&mut self, version: i32, at: Timestamp) -> Result<(), ManagedKeyError> {
        answered(self.answer_limit, async {
            sqlx::query(RETIRE_SQL)
                .bind(self.ring.as_str())
                .bind(at.to_sqlx())
                .execute(&mut *self.transaction)
                .await?;
            let activated = sqlx::query(ACTIVATE_SQL)
                .bind(self.ring.as_str())
                .bind(version)
                .bind(at.to_sqlx())
                .execute(&mut *self.transaction)
                .await?;
            if activated.rows_affected() == 1 {
                return Ok(());
            }
            Err(ManagedKeyError::MissingKey {
                ring: self.ring.to_string(),
                version,
            })
        })
        .await
    }

    async fn rewrap(
        &mut self,
        version: i32,
        wrapped: &[u8],
        at: Timestamp,
    ) -> Result<(), ManagedKeyError> {
        answered(self.answer_limit, async {
            sqlx::query(REWRAP_SQL)
                .bind(self.ring.as_str())
                .bind(version)
                .bind(wrapped)
                .execute(&mut *self.transaction)
                .await?;
            sqlx::query(ROOT_KEY_SINCE_SQL)
                .bind(self.ring.as_str())
                .bind(at.to_sqlx())
                .execute(&mut *self.transaction)
                .await?;
            Ok(())
        })
        .await
    }

    async fn delete_key(&mut self, version: i32) -> Result<DeleteOutcome, ManagedKeyError> {
        let deleted = sqlx::query(DELETE_SQL)
            .bind(self.ring.as_str())
            .bind(version)
            .execute(&mut *self.transaction);
        match answered(self.answer_limit, deleted).await {
            Ok(_) => Ok(DeleteOutcome::Deleted),
            Err(error) if error.as_database_error().is_some_and(refuses_delete) => {
                Ok(DeleteOutcome::InUse)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn require_open(&mut self, hook: &'static str) -> Result<(), ManagedKeyError> {
        let open = require_lent_transaction(&mut self.transaction);
        Ok(answered(self.answer_limit, open)
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    hook,
                    error = database_error_without_values(error),
                    "a hook left a transaction that cannot commit"
                );
            })?)
    }

    async fn commit(mut self) -> Result<(), ManagedKeyError> {
        self.require_open("KeyChangeLog::record or SealedRows::reseal")
            .await?;
        Ok(answered(self.answer_limit, self.transaction.commit()).await?)
    }
}

/// `ON DELETE RESTRICT` reports `restrict_violation`, `NO ACTION` reports `foreign_key_violation`.
/// <https://www.postgresql.org/docs/18/errcodes-appendix.html>
fn refuses_delete(error: &dyn sqlx::error::DatabaseError) -> bool {
    const RESTRICT_VIOLATION: &str = "23001";
    error.is_foreign_key_violation() || error.code().as_deref() == Some(RESTRICT_VIOLATION)
}
