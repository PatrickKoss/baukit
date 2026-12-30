use aws_lc_rs::digest;
use sqlx::{Connection as _, PgConnection, PgPool};
use uuid::Uuid;

use super::{
    SessionAccess,
    erased_sessions::keep_erased,
    pooled_transaction::{BEGIN, PooledTransaction, answered},
};

const SUBJECT_NAMESPACE: &str = "baukit_auth.browser_sessions.subject:";
const FAMILY_NAMESPACE: &str = "baukit_auth.browser_sessions.family:";

#[derive(Clone, Copy)]
enum SessionLock {
    Subject(i64),
    Family(i64),
}

impl SessionLock {
    async fn wait(self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        let (sql, key) = match self {
            Self::Subject(key) => ("SELECT pg_advisory_xact_lock_shared($1)", key),
            Self::Family(key) => ("SELECT pg_advisory_xact_lock($1)", key),
        };
        sqlx::query(sql).bind(key).execute(connection).await?;
        Ok(())
    }

    /// Takes the lock unless another transaction holds it or waits for it.
    async fn take_free(self, connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
        let (sql, key) = match self {
            Self::Subject(key) => ("SELECT pg_try_advisory_xact_lock_shared($1)", key),
            Self::Family(key) => ("SELECT pg_try_advisory_xact_lock($1)", key),
        };
        sqlx::query_scalar(sql)
            .bind(key)
            .fetch_one(connection)
            .await
    }
}

/// Takes the locks of a session transaction, before its first row lock and until it ends.
pub(super) async fn lock_sessions(
    connection: &mut PgConnection,
    access: &SessionAccess,
) -> Result<(), sqlx::Error> {
    for lock in session_locks(connection, access).await? {
        lock.wait(connection).await?;
    }
    Ok(())
}

/// Like [`lock_sessions`], but returns `false` instead of waiting. The transaction may then hold
/// some of the locks and has to end.
pub(super) async fn try_lock_sessions(
    connection: &mut PgConnection,
    access: &SessionAccess,
) -> Result<bool, sqlx::Error> {
    for lock in session_locks(connection, access).await? {
        if !lock.take_free(connection).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The locks of `access` in the order to take them.
///
/// Subjects come first, shared, so that sessions of one subject do not wait for each other and an
/// erasure waits for all of them. A login that ends the session of another subject takes both in
/// ascending key order. The presented family comes last, exclusive: two cookies of one family would
/// otherwise lock its rows in opposite orders.
async fn session_locks(
    connection: &mut PgConnection,
    access: &SessionAccess,
) -> Result<Vec<SessionLock>, sqlx::Error> {
    let presented = match access.presented() {
        Some(id) => stored_session(connection, id).await?,
        None => None,
    };
    let (previous, family_id) = presented.unzip();
    let mut subjects: Vec<i64> = access
        .signs_in()
        .into_iter()
        .chain(previous.as_deref())
        .map(subject_key)
        .collect();
    subjects.sort_unstable();
    subjects.dedup();
    let family = family_id.map(|id| lock_key(FAMILY_NAMESPACE, id.as_bytes()));
    Ok(subjects
        .into_iter()
        .map(SessionLock::Subject)
        .chain(family.map(SessionLock::Family))
        .collect())
}

/// The subject and the family of a row, which never change.
async fn stored_session(
    connection: &mut PgConnection,
    id: Uuid,
) -> Result<Option<(String, Uuid)>, sqlx::Error> {
    sqlx::query_as("SELECT subject, family_id FROM baukit_auth_browser_sessions WHERE id = $1")
        .bind(id)
        .fetch_optional(connection)
        .await
}

/// What the browsers of an erased subject learn from their next refresh.
#[derive(Clone, Copy)]
pub enum Farewell {
    /// That the session expired.
    SessionExpired,
    /// That the profile was erased.
    ProfileErased,
}

mod sealed {
    use super::Farewell;

    pub trait Erase {
        /// Waits for the open session transactions of the subject and then deletes its rows.
        fn erase_subject(
            self,
            subject: &str,
            farewell: Farewell,
        ) -> impl Future<Output = Result<u64, sqlx::Error>> + Send;
    }
}

/// Where [`erase_subject_browser_sessions`](super::erase_subject_browser_sessions) runs: a
/// `&PgPool` or a `&mut PgConnection`, which `&mut *transaction` also gives.
///
/// On a connection with an open sqlx transaction the erasure is part of that transaction. On a
/// pool or any other connection it begins and commits its own.
pub trait SessionErasureTarget: sealed::Erase {}

impl SessionErasureTarget for &PgPool {}

impl SessionErasureTarget for &mut PgConnection {}

impl sealed::Erase for &PgPool {
    async fn erase_subject(self, subject: &str, farewell: Farewell) -> Result<u64, sqlx::Error> {
        let mut transaction = PooledTransaction::new(self.acquire().await?);
        transaction.begin().await?;
        let erased = answered(lock_and_erase(transaction.connection()?, subject, farewell)).await?;
        transaction.commit().await?;
        Ok(erased)
    }
}

impl sealed::Erase for &mut PgConnection {
    /// Opens no savepoint in the caller's transaction. When one fails or is cancelled while it
    /// opens, sqlx rolls back twice and ends the caller's transaction:
    /// <https://github.com/launchbadge/sqlx/blob/v0.9.1/sqlx-postgres/src/transaction.rs>
    async fn erase_subject(self, subject: &str, farewell: Farewell) -> Result<u64, sqlx::Error> {
        if self.is_in_transaction() {
            return lock_and_erase(self, subject, farewell).await;
        }
        let mut transaction = answered(self.begin_with(BEGIN)).await?;
        let erased = answered(lock_and_erase(&mut transaction, subject, farewell)).await?;
        answered(transaction.commit()).await?;
        Ok(erased)
    }
}

/// The lock and the delete are two statements. A delete that waits itself keeps the snapshot from
/// before the wait and misses the successor that a refresh inserted meanwhile.
async fn lock_and_erase(
    connection: &mut PgConnection,
    subject: &str,
    farewell: Farewell,
) -> Result<u64, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(subject_key(subject))
        .execute(&mut *connection)
        .await?;
    if matches!(farewell, Farewell::ProfileErased) {
        keep_erased(connection, subject).await?;
    }
    Ok(
        sqlx::query("DELETE FROM baukit_auth_browser_sessions WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?
            .rows_affected(),
    )
}

pub(in crate::browser_session) fn subject_key(subject: &str) -> i64 {
    lock_key(SUBJECT_NAMESPACE, subject.as_bytes())
}

/// The first 64 bits of a SHA-256 digest, so that nobody can pick a subject that shares a lock.
fn lock_key(namespace: &str, name: &[u8]) -> i64 {
    let mut context = digest::Context::new(&digest::SHA256);
    context.update(namespace.as_bytes());
    context.update(name);
    context
        .finish()
        .as_ref()
        .iter()
        .take(size_of::<i64>())
        .fold(0, |key, byte| (key << 8) | i64::from(*byte))
}
