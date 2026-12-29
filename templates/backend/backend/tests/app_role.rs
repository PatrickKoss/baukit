//! What the login of the API and the worker may do in the database, and what it may not.

use std::{error::Error, path::PathBuf};

use baukit_test::{PostgresMigrationOwner, PostgresTestOptions};
use sqlx::{PgPool, postgres::PgListener};

use crate::support::database::{self, APP_ROLE};

const INSUFFICIENT_PRIVILEGE: &str = "42501";
const REFUSED: &[&str] = &[
    "CREATE TABLE extra (id bigint)",
    "CREATE SCHEMA extra",
    "ALTER TABLE items ADD COLUMN extra text",
    "DROP TABLE items",
    "TRUNCATE items",
    "SET ROLE app",
    "SELECT count(*) FROM _sqlx_migrations",
    "DELETE FROM _sqlx_migrations",
{% if context.auth_enabled %}    "UPDATE baukit_audit_entries SET event_type = 'login'",
    "DELETE FROM baukit_audit_heads",
    "UPDATE consent_records SET decision = 'granted'",
    "UPDATE baukit_activity_entries SET action = 'account.login'",
    "UPDATE baukit_activity_feeds SET owner_id = feed",
    "INSERT INTO baukit_audit_archive_chains (tenant_id, kind) VALUES ('other', 'main')",
    "UPDATE baukit_audit_archive_segments SET status = 'abandoned'",
    "DELETE FROM baukit_audit_archive_objects",
    "DELETE FROM baukit_audit_archived_consents",
    "UPDATE baukit_audit_archive_owners SET bound = true",
{% endif %}];

async fn refusal(pool: &PgPool, statement: &'static str) -> Result<Option<String>, sqlx::Error> {
    match sqlx::raw_sql(statement).execute(pool).await {
        Ok(_) => Ok(None),
        Err(sqlx::Error::Database(error)) => Ok(error.code().map(|code| code.into_owned())),
        Err(error) => Err(error),
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_app_role_reads_and_writes_rows_but_owns_nothing() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;

    for statement in REFUSED {
        assert_eq!(
            refusal(&pool, statement).await?.as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "{statement}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_table_of_a_later_migration_needs_no_grant_of_its_own() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let owner = database::owner_pool(&fixture).await?;
    sqlx::raw_sql("CREATE TABLE later (id bigserial PRIMARY KEY, name text NOT NULL)")
        .execute(&owner)
        .await?;

    for statement in [
        "INSERT INTO later (name) VALUES ('first')",
        "UPDATE later SET name = 'second'",
        "DELETE FROM later WHERE name = 'second'",
    ] {
        let changed = sqlx::query(statement).execute(&pool).await?.rows_affected();
        assert_eq!(changed, 1, "{statement}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_app_role_listens_for_notifications() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;
    let mut listener = PgListener::connect_with(&pool).await?;
    listener.listen("app_role").await?;

    sqlx::query("SELECT pg_notify('app_role', 'sent')")
        .execute(&pool)
        .await?;

    assert_eq!(listener.recv().await?.payload(), "sent");
    Ok(())
}

/// Roles belong to the server, so a shared server may already have this one.
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; starts a server without the app role"]
async fn the_migrations_name_the_missing_role_and_its_repair() -> Result<(), Box<dyn Error>> {
    let error = PostgresTestOptions::new()
        .with_own_container()
        .with_migration_owner(PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %})
        .with_migrations(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations"))
        .start()
        .await
        .err()
        .ok_or("the migrations ran without the app role")?;

    let mut messages = vec![error.to_string()];
    let mut source = error.source();
    while let Some(cause) = source {
        messages.push(cause.to_string());
        source = cause.source();
    }
    let text = messages.join(": ");
    assert!(
        text.contains(&format!("role {APP_ROLE} is missing")),
        "{text}"
    );
    assert!(text.contains("make db-up"), "{text}");
    Ok(())
}
