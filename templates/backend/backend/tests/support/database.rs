//! PostgreSQL as the product runs it. The owner runs the migrations, and the code under test logs
//! in with the role of the API and the worker, which has only the rights the migrations grant.

use baukit_test::{
    PostgresAppRole, PostgresMigrationOwner, PostgresTestContainer, PostgresTestError,
    PostgresTestOptions,
};
use sqlx::PgPool;

pub const APP_ROLE: &str = "{{ context.app_crate }}_app";
const MIGRATIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations");

pub fn options() -> Result<PostgresTestOptions, PostgresTestError> {
    Ok(PostgresTestOptions::new()
        .with_migrations(MIGRATIONS)
        .with_migration_owner(PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %})
        .with_app_role(PostgresAppRole::new(APP_ROLE, "app")?.with_migration_grants_only()))
}

/// Starts a database and connects as the app role.
pub async fn start() -> Result<(PostgresTestContainer, PgPool), PostgresTestError> {
    let fixture = options()?.start().await?;
    let pool = connect(app_url(&fixture)?).await?;
    Ok((fixture, pool))
}

pub fn app_url(fixture: &PostgresTestContainer) -> Result<&str, PostgresTestError> {
    fixture
        .app_connection_url()
        .ok_or(PostgresTestError::InvalidConnectionUrl)
}

/// Connects as the owner of the tables, for what the app role must not do.
pub async fn owner_pool(fixture: &PostgresTestContainer) -> Result<PgPool, PostgresTestError> {
    let url = fixture
        .owner_connection_url()
        .ok_or(PostgresTestError::InvalidConnectionUrl)?;
    connect(url).await
}

async fn connect(url: &str) -> Result<PgPool, PostgresTestError> {
    PgPool::connect(url)
        .await
        .map_err(PostgresTestError::Connect)
}
