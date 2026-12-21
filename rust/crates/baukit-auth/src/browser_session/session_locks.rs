use aws_lc_rs::digest;
use sqlx::{PgConnection, PgExecutor, Postgres, QueryBuilder};
use uuid::Uuid;

use super::store::SessionAccess;

const SUBJECT_NAMESPACE: &str = "baukit_auth.browser_sessions.subject:";
const FAMILY_NAMESPACE: &str = "baukit_auth.browser_sessions.family:";

/// Takes the locks of a session transaction, before its first row lock and until it ends.
///
/// Subjects come first, shared, so that sessions of one subject do not wait for each other and an
/// erasure waits for all of them. A login that ends the session of another subject takes both in
/// ascending key order. The presented family comes last, exclusive: two cookies of one family would
/// otherwise lock its rows in opposite orders.
pub(super) async fn lock_sessions(
    connection: &mut PgConnection,
    access: SessionAccess<'_>,
) -> Result<(), sqlx::Error> {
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
    for subject in subjects {
        sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
            .bind(subject)
            .execute(&mut *connection)
            .await?;
    }
    if let Some(family_id) = family_id {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock_key(FAMILY_NAMESPACE, family_id.as_bytes()))
            .execute(connection)
            .await?;
    }
    Ok(())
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

/// Waits for every open session transaction of the subject and then deletes its rows.
///
/// The lock and the delete are two statements of one simple query. A delete that waits itself keeps
/// the snapshot from before the wait and misses the successor that a refresh inserted meanwhile. A
/// simple query has no bind parameters, so the subject goes in as hexadecimal digits. The lock
/// statement returns no row, so the count is that of the delete.
pub(super) async fn erase_subject<'e, E>(executor: E, subject: &str) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let mut statements = QueryBuilder::<Postgres>::new("SELECT WHERE pg_advisory_xact_lock('");
    statements.push(subject_key(subject)).push(
        "'::bigint) IS NULL; DELETE FROM baukit_auth_browser_sessions
             WHERE subject = convert_from(decode('",
    );
    for byte in subject.bytes() {
        statements.push(format_args!("{byte:02x}"));
    }
    statements.push("', 'hex'), 'UTF8')");
    Ok(sqlx::raw_sql(statements.into_sql())
        .execute(executor)
        .await?
        .rows_affected())
}

fn subject_key(subject: &str) -> i64 {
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
