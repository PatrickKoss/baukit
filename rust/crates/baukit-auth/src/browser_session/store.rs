use std::fmt;

use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

/// One row of `baukit_auth_browser_sessions`. Token columns hold sealed bytes.
/// Debug output redacts the secret hash and every token column.
#[derive(Clone)]
pub struct SessionRow {
    pub(crate) id: Uuid,
    pub(crate) secret_hash: Vec<u8>,
    pub(crate) family_id: Uuid,
    pub(crate) subject: String,
    pub(crate) key_version: i32,
    /// Vault v2 record id; `None` for rows sealed field by field before it existed.
    pub(crate) record_id: Option<Uuid>,
    pub(crate) refresh_token: Vec<u8>,
    pub(crate) id_token: Option<Vec<u8>>,
    pub(crate) created_at: Timestamp,
    pub(crate) last_used_at: Timestamp,
    pub(crate) idle_expires_at: Timestamp,
    pub(crate) absolute_expires_at: Timestamp,
    pub(crate) revoked_at: Option<Timestamp>,
    pub(crate) rotated_to: Option<Uuid>,
    pub(crate) grace_access_token: Option<Vec<u8>>,
    pub(crate) grace_expires_at: Option<Timestamp>,
    pub(crate) grace_until: Option<Timestamp>,
}

impl fmt::Debug for SessionRow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionRow")
            .field("id", &self.id)
            .field("secret_hash", &"[REDACTED]")
            .field("family_id", &self.family_id)
            .field("subject", &self.subject)
            .field("key_version", &self.key_version)
            .field("record_id", &self.record_id)
            .field("refresh_token", &"[REDACTED]")
            .field("id_token", &self.id_token.as_ref().map(|_| "[REDACTED]"))
            .field("created_at", &self.created_at)
            .field("last_used_at", &self.last_used_at)
            .field("idle_expires_at", &self.idle_expires_at)
            .field("absolute_expires_at", &self.absolute_expires_at)
            .field("revoked_at", &self.revoked_at)
            .field("rotated_to", &self.rotated_to)
            .field(
                "grace_access_token",
                &self.grace_access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("grace_expires_at", &self.grace_expires_at)
            .field("grace_until", &self.grace_until)
            .finish()
    }
}

/// Session persistence port. Every operation runs inside one transaction.
pub trait SessionStore: Send + Sync + 'static {
    /// The open transaction `begin` returns.
    type Transaction: SessionTransaction;

    /// Opens a transaction.
    fn begin(&self) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send;
}

impl<S: SessionStore + ?Sized> SessionStore for std::sync::Arc<S> {
    type Transaction = S::Transaction;

    fn begin(&self) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send {
        S::begin(self)
    }
}

/// One open session-store transaction. Dropping it without `commit` rolls back.
pub trait SessionTransaction: Send {
    /// Loads a row and holds its lock until commit or drop.
    fn lock(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send;
    /// Inserts a new row.
    fn insert(&mut self, row: &SessionRow) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Points a row at its successor.
    fn mark_rotated(
        &mut self,
        id: Uuid,
        successor: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Revokes every live row of a family.
    fn revoke_family(
        &mut self,
        family_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Deletes every row of a family.
    fn delete_family(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Returns the family's newest row that was not rotated.
    fn family_head(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send;
    /// Commits the transaction.
    fn commit(self) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
}

/// PostgreSQL adapter over `baukit_auth_browser_sessions`.
#[derive(Clone, Debug)]
pub struct PostgresSessionStore {
    pool: PgPool,
}

impl PostgresSessionStore {
    pub(crate) const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SessionStore for PostgresSessionStore {
    type Transaction = PostgresSessionTransaction;

    async fn begin(&self) -> Result<PostgresSessionTransaction, sqlx::Error> {
        let transaction = self.pool.begin().await?;
        Ok(PostgresSessionTransaction { transaction })
    }
}

/// An open transaction of [`PostgresSessionStore`].
pub struct PostgresSessionTransaction {
    transaction: Transaction<'static, Postgres>,
}

macro_rules! columns {
    () => {
        "id, secret_hash, family_id, subject, key_version, record_id, refresh_token, id_token,
    created_at, last_used_at, idle_expires_at, absolute_expires_at, revoked_at, rotated_to,
    grace_access_token, grace_expires_at, grace_until"
    };
}

#[derive(sqlx::FromRow)]
struct StoredRow {
    id: Uuid,
    secret_hash: Vec<u8>,
    family_id: Uuid,
    subject: String,
    key_version: i32,
    record_id: Option<Uuid>,
    refresh_token: Vec<u8>,
    id_token: Option<Vec<u8>>,
    created_at: SqlTimestamp,
    last_used_at: SqlTimestamp,
    idle_expires_at: SqlTimestamp,
    absolute_expires_at: SqlTimestamp,
    revoked_at: Option<SqlTimestamp>,
    rotated_to: Option<Uuid>,
    grace_access_token: Option<Vec<u8>>,
    grace_expires_at: Option<SqlTimestamp>,
    grace_until: Option<SqlTimestamp>,
}

impl From<StoredRow> for SessionRow {
    fn from(row: StoredRow) -> Self {
        Self {
            id: row.id,
            secret_hash: row.secret_hash,
            family_id: row.family_id,
            subject: row.subject,
            key_version: row.key_version,
            record_id: row.record_id,
            refresh_token: row.refresh_token,
            id_token: row.id_token,
            created_at: row.created_at.to_jiff(),
            last_used_at: row.last_used_at.to_jiff(),
            idle_expires_at: row.idle_expires_at.to_jiff(),
            absolute_expires_at: row.absolute_expires_at.to_jiff(),
            revoked_at: row.revoked_at.map(SqlTimestamp::to_jiff),
            rotated_to: row.rotated_to,
            grace_access_token: row.grace_access_token,
            grace_expires_at: row.grace_expires_at.map(SqlTimestamp::to_jiff),
            grace_until: row.grace_until.map(SqlTimestamp::to_jiff),
        }
    }
}

impl SessionTransaction for PostgresSessionTransaction {
    async fn lock(&mut self, id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        let row: Option<StoredRow> = sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM baukit_auth_browser_sessions WHERE id = $1 FOR UPDATE"
        ))
        .bind(id)
        .fetch_optional(&mut *self.transaction)
        .await?;
        Ok(row.map(SessionRow::from))
    }

    async fn insert(&mut self, row: &SessionRow) -> Result<(), sqlx::Error> {
        sqlx::query(concat!(
            "INSERT INTO baukit_auth_browser_sessions (",
            columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)"
        ))
        .bind(row.id)
        .bind(&row.secret_hash)
        .bind(row.family_id)
        .bind(&row.subject)
        .bind(row.key_version)
        .bind(row.record_id)
        .bind(&row.refresh_token)
        .bind(row.id_token.as_ref())
        .bind(row.created_at.to_sqlx())
        .bind(row.last_used_at.to_sqlx())
        .bind(row.idle_expires_at.to_sqlx())
        .bind(row.absolute_expires_at.to_sqlx())
        .bind(row.revoked_at.map(ToSqlx::to_sqlx))
        .bind(row.rotated_to)
        .bind(row.grace_access_token.as_ref())
        .bind(row.grace_expires_at.map(ToSqlx::to_sqlx))
        .bind(row.grace_until.map(ToSqlx::to_sqlx))
        .execute(&mut *self.transaction)
        .await?;
        Ok(())
    }

    async fn mark_rotated(
        &mut self,
        id: Uuid,
        successor: Uuid,
        now: Timestamp,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE baukit_auth_browser_sessions
                 SET rotated_to = $2, last_used_at = $3,
                     grace_access_token = NULL, grace_expires_at = NULL, grace_until = NULL
                 WHERE id = $1",
        )
        .bind(id)
        .bind(successor)
        .bind(now.to_sqlx())
        .execute(&mut *self.transaction)
        .await?;
        Ok(())
    }

    async fn revoke_family(&mut self, family_id: Uuid, now: Timestamp) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE baukit_auth_browser_sessions
                 SET revoked_at = $2,
                     grace_access_token = NULL, grace_expires_at = NULL, grace_until = NULL
                 WHERE family_id = $1 AND revoked_at IS NULL",
        )
        .bind(family_id)
        .bind(now.to_sqlx())
        .execute(&mut *self.transaction)
        .await?;
        Ok(())
    }

    async fn delete_family(&mut self, family_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM baukit_auth_browser_sessions WHERE family_id = $1")
            .bind(family_id)
            .execute(&mut *self.transaction)
            .await?;
        Ok(())
    }

    async fn family_head(&mut self, family_id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        let row: Option<StoredRow> = sqlx::query_as(concat!(
            "SELECT ",
            columns!(),
            " FROM baukit_auth_browser_sessions
                 WHERE family_id = $1 AND rotated_to IS NULL
                 ORDER BY created_at DESC LIMIT 1 FOR UPDATE"
        ))
        .bind(family_id)
        .fetch_optional(&mut *self.transaction)
        .await?;
        Ok(row.map(SessionRow::from))
    }

    async fn commit(self) -> Result<(), sqlx::Error> {
        self.transaction.commit().await
    }
}

/// Deletes browser session families that can no longer be used.
///
/// A family goes when any of its rows was revoked before `cutoff`, or when its
/// absolute or idle lifetime ended before `cutoff`. Whole families are deleted so a rotated row never
/// outlives the row that detects its reuse. At most `limit` families go per call.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_browser_sessions<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: std::num::NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "DELETE FROM baukit_auth_browser_sessions WHERE family_id IN (
             SELECT family_id FROM baukit_auth_browser_sessions
             GROUP BY family_id
             HAVING min(revoked_at) < $1
                 OR max(absolute_expires_at) < $1
                 OR max(idle_expires_at) < $1
             ORDER BY family_id
             LIMIT $2
         )",
    )
    .bind(cutoff.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}

/// Deletes every browser session of one subject.
///
/// Use it for data-subject erasure and for "sign out everywhere". The refresh
/// tokens stay valid at the IdP until it expires or revokes them.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_subject_browser_sessions<'e, E>(
    executor: E,
    subject: &str,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM baukit_auth_browser_sessions WHERE subject = $1")
        .bind(subject)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use uuid::Uuid;

    use super::SessionRow;

    #[test]
    fn debug_redacts_hash_and_token_columns() {
        let now = Timestamp::now();
        let row = SessionRow {
            id: Uuid::nil(),
            secret_hash: b"hash-bytes-xyz".to_vec(),
            family_id: Uuid::nil(),
            subject: "user-1".to_owned(),
            key_version: 1,
            record_id: None,
            refresh_token: b"refresh-bytes-xyz".to_vec(),
            id_token: Some(b"id-bytes-xyz".to_vec()),
            created_at: now,
            last_used_at: now,
            idle_expires_at: now,
            absolute_expires_at: now,
            revoked_at: None,
            rotated_to: None,
            grace_access_token: Some(b"grace-bytes-xyz".to_vec()),
            grace_expires_at: None,
            grace_until: None,
        };

        let debug = format!("{row:?}");

        for secret in [
            row.secret_hash.as_slice(),
            row.refresh_token.as_slice(),
            b"id-bytes-xyz".as_slice(),
            b"grace-bytes-xyz".as_slice(),
        ] {
            assert!(!debug.contains(&format!("{secret:?}")));
        }
        assert!(debug.contains("user-1"));
        assert!(debug.contains("[REDACTED]"));
    }
}
