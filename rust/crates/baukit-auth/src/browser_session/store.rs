use std::{fmt, num::NonZeroU32, sync::Arc, time::Duration};

use baukit_core::{
    maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff},
    savepoint::Savepoint,
};
use baukit_credential_vault::managed::{
    KeyRingStore, ManagedKeys, PostgresKeyRingStore, RingName, RowWriteError,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use sqlx::{PgExecutor, PgPool};
use tokio::{sync::Semaphore, time::timeout};
use uuid::Uuid;

use super::crypto::SealedTokens;
use crate::postgres::{PURGE_LIMIT, purged};
use answers::PostgresAnswers;
use erased_sessions::{erased_session, forget_erased_family};
use pooled_transaction::{PooledTransaction, SILENT_BACKEND, answered};
use session_locks::{Farewell, lock_sessions, try_lock_sessions};

mod answers;
mod erased_sessions;
mod pooled_transaction;
mod session_locks;

pub(super) use erased_sessions::ErasedSession;
pub(super) use pooled_transaction::Backend;
pub use session_locks::SessionErasureTarget;
#[cfg(test)]
pub(super) use session_locks::subject_key;

/// The foreign key of the sealed tokens to their data key.
const FOREIGN_KEY: &str = "baukit_auth_browser_sessions_data_key";

/// How long an ended session family still detects the reuse of its cookies.
const ENDED_SESSION_RETENTION: SignedDuration = SignedDuration::from_hours(24);

/// One row of `baukit_auth_browser_sessions`.
/// Debug output redacts the secret hash and the sealed tokens.
#[derive(Clone)]
pub struct SessionRow {
    pub(crate) id: Uuid,
    pub(crate) secret_hash: Vec<u8>,
    pub(crate) family_id: Uuid,
    pub(crate) subject: String,
    /// `None` once the row was rotated or revoked, so that it keeps no data key alive.
    pub(crate) tokens: Option<SealedTokens>,
    pub(crate) created_at: Timestamp,
    pub(crate) last_used_at: Timestamp,
    pub(crate) idle_expires_at: Timestamp,
    pub(crate) absolute_expires_at: Timestamp,
    pub(crate) revoked_at: Option<Timestamp>,
    pub(crate) rotated_to: Option<Uuid>,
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
            .field("tokens", &self.tokens.as_ref().map(|_| "[REDACTED]"))
            .field("created_at", &self.created_at)
            .field("last_used_at", &self.last_used_at)
            .field("idle_expires_at", &self.idle_expires_at)
            .field("absolute_expires_at", &self.absolute_expires_at)
            .field("revoked_at", &self.revoked_at)
            .field("rotated_to", &self.rotated_to)
            .field("grace_expires_at", &self.grace_expires_at)
            .field("grace_until", &self.grace_until)
            .finish()
    }
}

/// A reservation that this instance owns.
#[derive(Clone)]
pub struct Claim {
    pub(crate) id: Uuid,
    pub(crate) owner: Vec<u8>,
    /// The expiry of the reservation while nobody challenges it.
    pub(crate) unchallenged: Timestamp,
}

/// What the answers to challenges may use of the connections.
#[derive(Clone)]
pub struct AnswerShare {
    /// Counts the answers that the database works on.
    pub(crate) backends: Arc<Semaphore>,
    /// Whether one connection may stay out of the pool between the answers.
    pub(crate) keeps_connection: bool,
}

/// Which sessions a transaction works on.
#[derive(Clone)]
pub enum SessionAccess {
    /// The family of the row whose cookie the browser presented.
    Presented(Uuid),
    /// A new family of `subject`, and the family of the `previous` cookie, which ends.
    SignIn {
        subject: String,
        previous: Option<Uuid>,
    },
}

impl SessionAccess {
    pub(crate) const fn presented(&self) -> Option<Uuid> {
        match self {
            Self::Presented(id) => Some(*id),
            Self::SignIn { previous, .. } => *previous,
        }
    }

    pub(crate) fn signs_in(&self) -> Option<&str> {
        match self {
            Self::Presented(_) => None,
            Self::SignIn { subject, .. } => Some(subject),
        }
    }
}

/// Session persistence port. Every operation runs inside one transaction.
pub trait SessionStore: Send + Sync + 'static {
    /// The store of the ring that seals the rows.
    type Keys: KeyRingStore + 'static;
    /// The open transaction `begin` returns.
    type Transaction: SessionTransaction;

    /// The keys of the ring that seals the rows.
    fn keys(&self) -> &ManagedKeys<Self::Keys>;

    /// The most transactions that can be open at the same time.
    fn connections(&self) -> u32;

    /// Opens a transaction. Until it ends, an erasure of its subjects waits for it, and so does
    /// every other transaction on the presented family. It holds a connection while it waits.
    fn begin(
        &self,
        access: &SessionAccess,
    ) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send;

    /// The connection that answers challenges, once it is open.
    type Answers: Send;

    /// Starts to answer with that share of the connections.
    fn answers(&self, share: AnswerShare) -> Self::Answers;

    /// Withdraws the challenges of the `open` claims and deletes the `released` ones, without any
    /// lock of a family. It returns the ids of the deleted ones. It commits without waiting for a
    /// replica, because one that hangs would keep the owner from answering. It ends within
    /// about 2.3 seconds.
    fn answer(
        &self,
        answers: &mut Self::Answers,
        open: &[Claim],
        released: &[Claim],
    ) -> impl Future<Output = Result<Vec<Uuid>, sqlx::Error>> + Send;

    /// Like [`Self::begin`], but the server ends the wait for the locks after a while. Dropping
    /// the transaction without `commit` frees its connection at once and does not wait for the
    /// database, which may hold the locks for longer. The `backend` stays taken for as long. The
    /// server ends a transaction that waits longer than `idle` for its next statement.
    fn begin_bounded(
        &self,
        access: &SessionAccess,
        backend: Backend,
        idle: Duration,
    ) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send;

    /// Like [`Self::begin`], but returns `None` instead of waiting for another transaction.
    fn try_begin(
        &self,
        access: &SessionAccess,
    ) -> impl Future<Output = Result<Option<Self::Transaction>, sqlx::Error>> + Send;
}

impl<S: SessionStore + ?Sized> SessionStore for std::sync::Arc<S> {
    type Keys = S::Keys;
    type Transaction = S::Transaction;
    type Answers = S::Answers;

    fn answers(&self, share: AnswerShare) -> Self::Answers {
        S::answers(self, share)
    }

    fn answer(
        &self,
        answers: &mut Self::Answers,
        open: &[Claim],
        released: &[Claim],
    ) -> impl Future<Output = Result<Vec<Uuid>, sqlx::Error>> + Send {
        S::answer(self, answers, open, released)
    }

    fn begin_bounded(
        &self,
        access: &SessionAccess,
        backend: Backend,
        idle: Duration,
    ) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send {
        S::begin_bounded(self, access, backend, idle)
    }

    fn keys(&self) -> &ManagedKeys<Self::Keys> {
        S::keys(self)
    }

    fn connections(&self) -> u32 {
        S::connections(self)
    }

    fn begin(
        &self,
        access: &SessionAccess,
    ) -> impl Future<Output = Result<Self::Transaction, sqlx::Error>> + Send {
        S::begin(self, access)
    }

    fn try_begin(
        &self,
        access: &SessionAccess,
    ) -> impl Future<Output = Result<Option<Self::Transaction>, sqlx::Error>> + Send {
        S::try_begin(self, access)
    }
}

impl SessionRow {
    /// Whether a refresh with this row's cookie got an access token. `mark_presented` moves
    /// `last_used_at` past `created_at`, and nothing else does.
    pub(crate) fn was_presented(&self) -> bool {
        self.last_used_at != self.created_at
    }
}

/// A row, and what the database's clock says about it.
pub struct TimedRow {
    pub(crate) row: SessionRow,
    /// The time of the read.
    pub(crate) read_at: Timestamp,
    /// When a cookie of the family last got an access token.
    pub(crate) refreshed_at: Timestamp,
}

/// One open session-store transaction. Dropping it without `commit` rolls back.
pub trait SessionTransaction: Send {
    /// Loads a row and holds its lock until commit or drop.
    fn lock(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send;
    /// Like [`Self::lock`], with times of the database's clock.
    fn lock_timed(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<TimedRow>, sqlx::Error>> + Send;
    /// Like [`Self::lock_timed`], without the lock.
    fn read_timed(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<TimedRow>, sqlx::Error>> + Send;
    /// Whether the subject has a live family besides `family_id` that began at `since` or later on
    /// the database's clock.
    fn signed_in_since(
        &mut self,
        subject: &str,
        family_id: Uuid,
        since: Timestamp,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send;
    /// Inserts a new row. A refused data key leaves the transaction usable. The first row of a
    /// family gets its creation time from the database's clock.
    fn insert(
        &mut self,
        row: &SessionRow,
    ) -> impl Future<Output = Result<(), RowWriteError>> + Send;
    /// Deletes a row of the subject that no other row points at, if it exists.
    fn delete(
        &mut self,
        subject: &str,
        id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Points a row at its successor and drops its tokens.
    fn mark_rotated(
        &mut self,
        id: Uuid,
        successor: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Records on the database's clock that a refresh with a row's cookie gets an access token,
    /// also when that clock still reads the instant that created the row.
    fn mark_presented(&mut self, id: Uuid) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// Revokes every live row of a family and drops their tokens.
    fn revoke_family(
        &mut self,
        family_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send;
    /// The session with that cookie id that a profile erasure ended.
    fn erased_session(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<ErasedSession>, sqlx::Error>> + Send;
    /// Deletes every row of a family, also what a profile erasure kept of it.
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
#[derive(Clone)]
pub struct PostgresSessionStore {
    pool: PgPool,
    keys: ManagedKeys<PostgresKeyRingStore>,
}

impl PostgresSessionStore {
    pub(crate) const fn new(pool: PgPool, keys: ManagedKeys<PostgresKeyRingStore>) -> Self {
        Self { pool, keys }
    }

    fn opened(&self, open: PooledTransaction) -> PostgresSessionTransaction {
        PostgresSessionTransaction {
            open,
            ring: self.keys.ring().clone(),
        }
    }
}

impl SessionStore for PostgresSessionStore {
    type Keys = PostgresKeyRingStore;
    type Transaction = PostgresSessionTransaction;
    type Answers = PostgresAnswers;

    fn answers(&self, share: AnswerShare) -> PostgresAnswers {
        PostgresAnswers::new(share)
    }

    async fn answer(
        &self,
        answers: &mut PostgresAnswers,
        open: &[Claim],
        released: &[Claim],
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        answers.send(&self.pool, open, released).await
    }

    async fn begin_bounded(
        &self,
        access: &SessionAccess,
        backend: Backend,
        idle: Duration,
    ) -> Result<PostgresSessionTransaction, sqlx::Error> {
        let mut open = PooledTransaction::given_up_on_drop(
            self.pool.acquire().await?,
            backend,
            SILENT_BACKEND,
        );
        open.begin().await?;
        sqlx::query(
            "SELECT set_config('lock_timeout', '3s', true),
                 set_config('idle_in_transaction_session_timeout', $1, true)",
        )
        .bind(
            i32::try_from(idle.as_millis())
                .unwrap_or(i32::MAX)
                .to_string(),
        )
        .execute(open.connection()?)
        .await?;
        lock_sessions(open.connection()?, access).await?;
        Ok(self.opened(open))
    }

    fn keys(&self) -> &ManagedKeys<PostgresKeyRingStore> {
        &self.keys
    }

    fn connections(&self) -> u32 {
        self.pool.options().get_max_connections()
    }

    async fn begin(
        &self,
        access: &SessionAccess,
    ) -> Result<PostgresSessionTransaction, sqlx::Error> {
        let mut open = PooledTransaction::new(self.pool.acquire().await?);
        open.begin().await?;
        answered(lock_sessions(open.connection()?, access)).await?;
        Ok(self.opened(open))
    }

    async fn try_begin(
        &self,
        access: &SessionAccess,
    ) -> Result<Option<PostgresSessionTransaction>, sqlx::Error> {
        let mut open = PooledTransaction::new(self.pool.acquire().await?);
        open.begin().await?;
        if answered(try_lock_sessions(open.connection()?, access)).await? {
            return Ok(Some(self.opened(open)));
        }
        open.roll_back().await?;
        Ok(None)
    }
}

/// An open transaction of [`PostgresSessionStore`].
pub struct PostgresSessionTransaction {
    open: PooledTransaction,
    ring: RingName,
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
    key_version: Option<i32>,
    record_id: Option<Uuid>,
    refresh_token: Option<Vec<u8>>,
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

#[derive(sqlx::FromRow)]
struct StoredTimedRow {
    #[sqlx(flatten)]
    row: StoredRow,
    read_at: SqlTimestamp,
    refreshed_at: SqlTimestamp,
}

impl From<StoredRow> for SessionRow {
    fn from(row: StoredRow) -> Self {
        let tokens = sealed_tokens(
            row.key_version,
            row.record_id,
            row.refresh_token,
            row.id_token,
            row.grace_access_token,
        );
        Self {
            id: row.id,
            secret_hash: row.secret_hash,
            family_id: row.family_id,
            subject: row.subject,
            tokens,
            created_at: row.created_at.to_jiff(),
            last_used_at: row.last_used_at.to_jiff(),
            idle_expires_at: row.idle_expires_at.to_jiff(),
            absolute_expires_at: row.absolute_expires_at.to_jiff(),
            revoked_at: row.revoked_at.map(SqlTimestamp::to_jiff),
            rotated_to: row.rotated_to,
            grace_expires_at: row.grace_expires_at.map(SqlTimestamp::to_jiff),
            grace_until: row.grace_until.map(SqlTimestamp::to_jiff),
        }
    }
}

fn sealed_tokens(
    key_version: Option<i32>,
    record_id: Option<Uuid>,
    refresh_token: Option<Vec<u8>>,
    id_token: Option<Vec<u8>>,
    grace_access_token: Option<Vec<u8>>,
) -> Option<SealedTokens> {
    Some(SealedTokens {
        key_version: key_version?,
        record_id: record_id?,
        refresh_token: refresh_token?,
        id_token,
        grace_access_token,
    })
}

macro_rules! timed_row {
    () => {
        concat!(
            "SELECT ",
            columns!(),
            ", clock_timestamp() AS read_at,
                 COALESCE((
                     SELECT max(used.last_used_at) FROM baukit_auth_browser_sessions used
                     WHERE used.family_id = session.family_id
                         AND (used.id = used.family_id OR used.last_used_at <> used.created_at)
                 ), created_at) AS refreshed_at
                 FROM baukit_auth_browser_sessions session WHERE id = $1"
        )
    };
}

impl PostgresSessionTransaction {
    async fn timed(
        &mut self,
        sql: &'static str,
        id: Uuid,
    ) -> Result<Option<TimedRow>, sqlx::Error> {
        let timed: Option<StoredTimedRow> = answered(
            sqlx::query_as(sql)
                .bind(id)
                .fetch_optional(self.open.connection()?),
        )
        .await?;
        Ok(timed.map(|timed| TimedRow {
            row: timed.row.into(),
            read_at: timed.read_at.to_jiff(),
            refreshed_at: timed.refreshed_at.to_jiff(),
        }))
    }

    async fn insert_row(&mut self, row: &SessionRow) -> Result<(), RowWriteError> {
        let refused = |error| RowWriteError::from_database(error, FOREIGN_KEY);
        let tokens = row.tokens.as_ref();
        let mut savepoint = Savepoint::open(self.open.connection().map_err(refused)?)
            .await
            .map_err(refused)?;
        let inserted = sqlx::query(concat!(
            "INSERT INTO baukit_auth_browser_sessions (",
            columns!(),
            ", ring) VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
             CASE WHEN $1 = $3 THEN statement_timestamp() ELSE $9 END,
             CASE WHEN $1 = $3 THEN statement_timestamp() ELSE $10 END,
             $11, $12, $13, $14, $15,
             $16, $17, $18)"
        ))
        .bind(row.id)
        .bind(&row.secret_hash)
        .bind(row.family_id)
        .bind(&row.subject)
        .bind(tokens.map(|tokens| tokens.key_version))
        .bind(tokens.map(|tokens| tokens.record_id))
        .bind(tokens.map(|tokens| tokens.refresh_token.as_slice()))
        .bind(tokens.and_then(|tokens| tokens.id_token.as_deref()))
        .bind(row.created_at.to_sqlx())
        .bind(row.last_used_at.to_sqlx())
        .bind(row.idle_expires_at.to_sqlx())
        .bind(row.absolute_expires_at.to_sqlx())
        .bind(row.revoked_at.map(ToSqlx::to_sqlx))
        .bind(row.rotated_to)
        .bind(tokens.and_then(|tokens| tokens.grace_access_token.as_deref()))
        .bind(row.grace_expires_at.map(ToSqlx::to_sqlx))
        .bind(row.grace_until.map(ToSqlx::to_sqlx))
        .bind(tokens.map(|_| self.ring.as_str()))
        .execute(savepoint.connection())
        .await
        .map(drop)
        .map_err(refused);
        savepoint.close(inserted, refused).await
    }
}

impl SessionTransaction for PostgresSessionTransaction {
    async fn lock(&mut self, id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        let row: Option<StoredRow> = answered(
            sqlx::query_as(concat!(
                "SELECT ",
                columns!(),
                " FROM baukit_auth_browser_sessions WHERE id = $1 FOR UPDATE"
            ))
            .bind(id)
            .fetch_optional(self.open.connection()?),
        )
        .await?;
        Ok(row.map(SessionRow::from))
    }

    async fn lock_timed(&mut self, id: Uuid) -> Result<Option<TimedRow>, sqlx::Error> {
        self.timed(concat!(timed_row!(), " FOR UPDATE"), id).await
    }

    async fn read_timed(&mut self, id: Uuid) -> Result<Option<TimedRow>, sqlx::Error> {
        self.timed(timed_row!(), id).await
    }

    async fn signed_in_since(
        &mut self,
        subject: &str,
        family_id: Uuid,
        since: Timestamp,
    ) -> Result<bool, sqlx::Error> {
        answered(
            sqlx::query_scalar(
                "SELECT EXISTS (
                 SELECT 1 FROM baukit_auth_browser_sessions
                 WHERE subject = $1 AND id = family_id AND family_id <> $2
                     AND created_at >= $3 AND revoked_at IS NULL)",
            )
            .bind(subject)
            .bind(family_id)
            .bind(since.to_sqlx())
            .fetch_one(self.open.connection()?),
        )
        .await
    }

    async fn insert(&mut self, row: &SessionRow) -> Result<(), RowWriteError> {
        answered(async { Ok(self.insert_row(row).await) })
            .await
            .map_err(|error| RowWriteError::Other(error.into()))?
    }

    async fn delete(&mut self, subject: &str, id: Uuid) -> Result<(), sqlx::Error> {
        answered(
            sqlx::query("DELETE FROM baukit_auth_browser_sessions WHERE subject = $1 AND id = $2")
                .bind(subject)
                .bind(id)
                .execute(self.open.connection()?),
        )
        .await?;
        Ok(())
    }

    async fn mark_rotated(&mut self, id: Uuid, successor: Uuid) -> Result<(), sqlx::Error> {
        answered(
            sqlx::query(
                "UPDATE baukit_auth_browser_sessions
                 SET rotated_to = $2,
                     ring = NULL, key_version = NULL, record_id = NULL,
                     refresh_token = NULL, id_token = NULL,
                     grace_access_token = NULL, grace_expires_at = NULL, grace_until = NULL
                 WHERE id = $1",
            )
            .bind(id)
            .bind(successor)
            .execute(self.open.connection()?),
        )
        .await?;
        Ok(())
    }

    async fn mark_presented(&mut self, id: Uuid) -> Result<(), sqlx::Error> {
        answered(
            sqlx::query(
                "UPDATE baukit_auth_browser_sessions
                 SET last_used_at = CASE WHEN statement_timestamp() = created_at
                     THEN created_at + INTERVAL '1 microsecond' ELSE statement_timestamp() END
                 WHERE id = $1",
            )
            .bind(id)
            .execute(self.open.connection()?),
        )
        .await?;
        Ok(())
    }

    async fn revoke_family(&mut self, family_id: Uuid, now: Timestamp) -> Result<(), sqlx::Error> {
        answered(
            sqlx::query(
                "UPDATE baukit_auth_browser_sessions
                 SET revoked_at = $2,
                     ring = NULL, key_version = NULL, record_id = NULL,
                     refresh_token = NULL, id_token = NULL,
                     grace_access_token = NULL, grace_expires_at = NULL, grace_until = NULL
                 WHERE family_id = $1 AND revoked_at IS NULL",
            )
            .bind(family_id)
            .bind(now.to_sqlx())
            .execute(self.open.connection()?),
        )
        .await?;
        Ok(())
    }

    async fn erased_session(&mut self, id: Uuid) -> Result<Option<ErasedSession>, sqlx::Error> {
        answered(erased_session(self.open.connection()?, id)).await
    }

    async fn delete_family(&mut self, family_id: Uuid) -> Result<(), sqlx::Error> {
        answered(forget_erased_family(self.open.connection()?, family_id)).await?;
        answered(
            sqlx::query("DELETE FROM baukit_auth_browser_sessions WHERE family_id = $1")
                .bind(family_id)
                .execute(self.open.connection()?),
        )
        .await?;
        Ok(())
    }

    async fn family_head(&mut self, family_id: Uuid) -> Result<Option<SessionRow>, sqlx::Error> {
        let row: Option<StoredRow> = answered(
            sqlx::query_as(concat!(
                "SELECT ",
                columns!(),
                " FROM baukit_auth_browser_sessions
                 WHERE family_id = $1 AND rotated_to IS NULL
                 ORDER BY created_at DESC LIMIT 1 FOR UPDATE"
            ))
            .bind(family_id)
            .fetch_optional(self.open.connection()?),
        )
        .await?;
        Ok(row.map(SessionRow::from))
    }

    async fn commit(self) -> Result<(), sqlx::Error> {
        self.open.commit().await.map(drop)
    }
}

/// Deletes browser session families that can no longer be used.
///
/// A family goes when any of its rows was revoked before `cutoff`, or when its
/// absolute or idle lifetime ended before `cutoff`. Whole families are deleted so a rotated row never
/// outlives the row that detects its reuse. At most `limit` families go per call.
/// It waits for no row lock: a family with a row that a request holds stays for a later call and
/// does not count towards `limit`.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_browser_sessions<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    purge_families(executor, cutoff, limit)
        .await
        .map(|purged| purged.deleted)
}

#[derive(sqlx::FromRow)]
struct PurgedFamilies {
    #[sqlx(try_from = "i64")]
    families: u64,
    #[sqlx(try_from = "i64")]
    deleted: u64,
}

impl PurgedFamilies {
    fn batch(&self, limit: NonZeroU32) -> PurgeBatch {
        PurgeBatch {
            deleted: self.deleted,
            more: self.families >= u64::from(limit.get()),
            findings: 0,
        }
    }
}

/// Locks ended families until it has `limit` whole ones, and deletes those. It steps over a family
/// with a locked row without counting it, so such families neither fill a batch nor end a run.
async fn purge_families<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<PurgedFamilies, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    sqlx::query_as(
        "WITH ended AS MATERIALIZED (
             SELECT family_id, count(*) AS size FROM baukit_auth_browser_sessions
             GROUP BY family_id
             HAVING min(revoked_at) < $1
                 OR max(absolute_expires_at) < $1
                 OR max(idle_expires_at) < $1
         ), locked AS MATERIALIZED (
             SELECT ended.family_id
             FROM ended CROSS JOIN LATERAL (
                 SELECT count(*) AS size FROM (
                     SELECT 1 FROM baukit_auth_browser_sessions session
                     WHERE session.family_id = ended.family_id
                     FOR UPDATE SKIP LOCKED
                 ) AS unlocked
             ) AS held
             WHERE held.size = ended.size
             LIMIT $2
         ), deleted AS (
             DELETE FROM baukit_auth_browser_sessions
             WHERE family_id IN (SELECT family_id FROM locked)
             RETURNING 1
         )
         SELECT (SELECT count(*) FROM locked) AS families,
                (SELECT count(*) FROM deleted) AS deleted",
    )
    .bind(cutoff.to_sqlx())
    .bind(i64::from(limit.get()))
    .fetch_one(executor)
    .await
}

pub(crate) fn purges(pool: &PgPool) -> Purges {
    family_purges(pool).with_all(erased_sessions::purges(pool))
}

fn family_purges(pool: &PgPool) -> Purges {
    let pool = pool.clone();
    Purges::new().with("baukit_auth_browser_sessions", move |now| {
        let pool = pool.clone();
        async move {
            let before = cutoff(now, ENDED_SESSION_RETENTION);
            let mut connection = pool.acquire().await?;
            let purge = purge_families(&mut *connection, before, PURGE_BATCH);
            let answer = timeout(PURGE_LIMIT, purge).await.ok();
            purged(connection, answer).map(|families| families.batch(PURGE_BATCH))
        }
    })
}

/// Deletes every browser session of one subject.
///
/// Use it for "sign out everywhere". The next refresh of each browser answers `session_expired`.
/// When the profile goes too, call [`erase_profile_browser_sessions`]. The refresh tokens stay valid
/// at the IdP until it expires or revokes them.
///
/// It waits for each login that is being stored and each refresh and sign-out of the subject that is
/// already running, and deletes the session that one stored. Later ones wait for the caller's
/// transaction to end and then find their session gone. Each waiting call holds a connection, for
/// as long as one IdP request.
///
/// `target` is a `&PgPool`, a `&mut PgConnection` or a `&mut *transaction`. In a transaction that
/// sqlx opened the erasure is a part of it, and after an error the caller rolls it back. Otherwise
/// the erasure commits by itself.
///
/// The transaction has to be `READ COMMITTED`, also when it is the default of the pool. A
/// `REPEATABLE READ` or `SERIALIZABLE` one misses a login that commits after its snapshot, and
/// fails with SQLSTATE 40001 when a refresh or sign-out changed a session since.
///
/// Erase one subject per transaction: two in one transaction can deadlock with a login that
/// replaces a session of the one with a session of the other.
///
/// When the erasure commits by itself, it waits at most 20 seconds for each lock and 25 seconds for
/// each answer of the database. In a transaction of the caller it sets no limit, and that
/// transaction's own settings apply.
///
/// # Errors
///
/// Returns any database error unchanged. SQLSTATE 55P03 means that a lock took too long. The
/// erasure deleted nothing then, and the caller can repeat it on the same connection.
/// [`sqlx::Error::Io`] means that the database did not answer, so nobody knows whether the erasure
/// committed. A `&mut PgConnection` still has a statement in flight then. Close it and repeat the
/// erasure on a new one. On a pool the erasure takes care of its connection.
pub async fn erase_subject_browser_sessions(
    target: impl SessionErasureTarget,
    subject: &str,
) -> Result<u64, sqlx::Error> {
    target
        .erase_subject(subject, Farewell::SessionExpired)
        .await
}

/// Deletes every browser session of a subject whose profile is erased.
///
/// It works like [`erase_subject_browser_sessions`], and the next refresh of each browser answers
/// `profile_erased`, so that the app there can delete its data too. For that it keeps the random id
/// and the SHA-256 of the random secret of each cookie that a browser may still send, without the
/// subject. A sign-out or a sign-in in that browser deletes them. Otherwise [`purges`](crate::purges)
/// does once the idle lifetime of the session is over.
///
/// Call it in the transaction that erases the profile. The browser would otherwise delete data of a
/// profile that is still there. It needs the table of
/// [`POSTGRES_ERASED_SESSIONS_MIGRATION_SQL`](super::POSTGRES_ERASED_SESSIONS_MIGRATION_SQL).
///
/// # Errors
///
/// The same as [`erase_subject_browser_sessions`].
pub async fn erase_profile_browser_sessions(
    target: impl SessionErasureTarget,
    subject: &str,
) -> Result<u64, sqlx::Error> {
    target.erase_subject(subject, Farewell::ProfileErased).await
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use uuid::Uuid;

    use super::{SealedTokens, SessionRow};

    #[test]
    fn debug_redacts_hash_and_token_columns() {
        let now = Timestamp::now();
        let row = SessionRow {
            id: Uuid::nil(),
            secret_hash: b"hash-bytes-xyz".to_vec(),
            family_id: Uuid::nil(),
            subject: "user-1".to_owned(),
            tokens: Some(SealedTokens {
                key_version: 1,
                record_id: Uuid::nil(),
                refresh_token: b"refresh-bytes-xyz".to_vec(),
                id_token: Some(b"id-bytes-xyz".to_vec()),
                grace_access_token: Some(b"grace-bytes-xyz".to_vec()),
            }),
            created_at: now,
            last_used_at: now,
            idle_expires_at: now,
            absolute_expires_at: now,
            revoked_at: None,
            rotated_to: None,
            grace_expires_at: None,
            grace_until: None,
        };

        let debug = format!("{row:?}");

        for secret in [
            row.secret_hash.as_slice(),
            b"refresh-bytes-xyz".as_slice(),
            b"id-bytes-xyz".as_slice(),
            b"grace-bytes-xyz".as_slice(),
        ] {
            assert!(!debug.contains(&format!("{secret:?}")));
        }
        assert!(debug.contains("user-1"));
        assert!(debug.contains("[REDACTED]"));
    }
}
