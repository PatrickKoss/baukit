//! What a login that owns no table may do with the feed.
use std::num::NonZeroU32;

use baukit_audit::{
    ACTIVITY_RETENTION, ActivityLog as _, POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL,
    POSTGRES_ACTIVITY_MIGRATION_SQL, PostgresActivityLog,
};
use baukit_test::{PostgresAppRole, PostgresTestOptions};
use jiff::SignedDuration;
use sqlx::PgPool;

use super::support::{Note, TestError, account, after, counts, entries, note, start};

const APP_ROLE: &str = "activity_app";
/// What the generated backend grants before a later migration creates the tables.
const DEFAULT_RIGHTS: &str = "GRANT USAGE ON SCHEMA public TO activity_app; \
    ALTER DEFAULT PRIVILEGES IN SCHEMA public \
      GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO activity_app";
/// The rights the README lists.
const LEAST_RIGHTS: &str = "REVOKE ALL ON baukit_activity_feeds, baukit_activity_entries \
      FROM activity_app; \
    GRANT SELECT, INSERT, DELETE ON baukit_activity_feeds, baukit_activity_entries \
      TO activity_app; \
    GRANT UPDATE (item_count) ON baukit_activity_entries TO activity_app";
const INSUFFICIENT_PRIVILEGE: &str = "42501";

async fn write_read_purge_and_erase(log: &PostgresActivityLog) -> Result<(), TestError> {
    let owner = account(1);
    for _ in 0..2 {
        log.record(note(owner, Note::Updated, 7), start()).await?;
    }
    log.record(
        note(owner, Note::Deleted, 7),
        after(SignedDuration::from_mins(1)),
    )
    .await?;
    assert_eq!(
        counts(&entries(log, owner).await?),
        [("note.deleted", 1), ("note.updated", 2)]
    );
    let now = after(ACTIVITY_RETENTION + SignedDuration::from_secs(1));
    assert_eq!(log.delete_expired(now, NonZeroU32::MIN).await?, 1);
    assert_eq!(counts(&entries(log, owner).await?), [("note.deleted", 1)]);
    assert!(log.forget(owner).await?);
    assert_eq!(entries(log, owner).await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_login_without_ownership_writes_reads_purges_and_erases() -> Result<(), TestError> {
    let role = PostgresAppRole::new(APP_ROLE, "activity-app")?.with_migration_grants_only();
    let container = PostgresTestOptions::new()
        .with_app_role(role)
        .start()
        .await?;
    let owner = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(DEFAULT_RIGHTS).execute(&owner).await?;
    for migration in [
        POSTGRES_ACTIVITY_MIGRATION_SQL,
        POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&owner).await?;
    }
    let app = PgPool::connect(container.app_connection_url().ok_or("no app role")?).await?;
    let log = PostgresActivityLog::new(app.clone());

    write_read_purge_and_erase(&log).await?;
    sqlx::raw_sql(LEAST_RIGHTS).execute(&owner).await?;
    write_read_purge_and_erase(&log).await?;

    let refused = sqlx::raw_sql("UPDATE baukit_activity_entries SET action = 'other'")
        .execute(&app)
        .await;
    let code = refused
        .err()
        .and_then(|error| error.into_database_error())
        .and_then(|error| error.code().map(|code| code.into_owned()));
    assert_eq!(code.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}
