#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! A traced build logs in with the app role, which may not create tables.

use std::error::Error;

use baukit_test::{
    PostgresAppRole, PostgresMigrationOwner, PostgresTestContainer, PostgresTestOptions,
};
use baukit_trace::{
    NdjsonFileSink, SelectedTraceSink, TraceRecord, TraceRun,
    database::{DatabaseTrace, TraceTx, database_trace_lines},
};
use sqlx::PgPool;

const JOBS_MIGRATIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../baukit-jobs/migrations");
const GRANTS: &str = "GRANT USAGE ON SCHEMA public TO trace_app; \
     GRANT USAGE ON SEQUENCE baukit_trace_seq TO trace_app;";

async fn a_traced_write_commits(database: &PostgresTestContainer) -> Result<(), Box<dyn Error>> {
    let app = PgPool::connect(database.app_connection_url().ok_or("no app role")?).await?;
    let dir = tempfile::tempdir()?;
    let sink = NdjsonFileSink::new(dir.path(), TraceRun::new("api", 0)?);
    let trace = DatabaseTrace::new(SelectedTraceSink::File(sink));

    trace.prepare(&app).await?;
    let mut transaction = TraceTx::begin(&app).await?;
    let record = TraceRecord::new("JobLease", "api", "Enqueue");
    trace.record_next(transaction.conn(), &record).await?;
    transaction.commit().await?;

    assert_eq!(database_trace_lines(&app).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_app_role_writes_trace_lines() -> Result<(), Box<dyn Error>> {
    let database = PostgresTestOptions::new()
        .with_migrations(JOBS_MIGRATIONS)
        .with_app_role(PostgresAppRole::new("trace_app", "app")?)
        .start()
        .await?;
    a_traced_write_commits(&database).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_app_role_writes_trace_lines_with_only_the_grants_of_the_migrations()
-> Result<(), Box<dyn Error>> {
    let migrations = tempfile::tempdir()?;
    for entry in std::fs::read_dir(JOBS_MIGRATIONS)? {
        let entry = entry?;
        std::fs::copy(entry.path(), migrations.path().join(entry.file_name()))?;
    }
    std::fs::write(migrations.path().join("9999_grants.sql"), GRANTS)?;
    let database = PostgresTestOptions::new()
        .with_migrations(migrations.path())
        .with_migration_owner(PostgresMigrationOwner::default())
        .with_app_role(PostgresAppRole::new("trace_app", "app")?.with_migration_grants_only())
        .start()
        .await?;
    a_traced_write_commits(&database).await
}
