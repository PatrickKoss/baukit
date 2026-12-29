use baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL;
use baukit_erasure::{
    POSTGRES_MIGRATION_SQL, PostgresErasureStore, test_support::started_hash_keys,
};
use baukit_test::{
    PostgresDatabaseName, PostgresTestContainer, PostgresTestDatabase, PostgresTestDatabases,
    SHARED_SERVER_URL_VAR,
};
use sqlx::{AssertSqlSafe, Connection as _, PgConnection, PgPool};
use std::error::Error;

const TEMPLATE_NAME: &str = "baukit_tpl_erasure_v1";
const TEMPLATE_LOCK_KEY: i64 = 0x6572_6173_7572_6531;

const MIGRATIONS: [&str; 22] = [
    baukit_jobs::POSTGRES_MIGRATION_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
    DATA_KEYS_MIGRATION_SQL,
    POSTGRES_MIGRATION_SQL,
    baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
    baukit_erasure::POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL,
    baukit_erasure::POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL,
    baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
    baukit_erasure::POSTGRES_JOB_TRIGGER_MIGRATION_SQL,
    baukit_erasure::POSTGRES_CANCELLED_JOB_MIGRATION_SQL,
    baukit_erasure::POSTGRES_SUBJECT_KEY_INDEX_MIGRATION_SQL,
    baukit_erasure::POSTGRES_SUBJECT_KEYS_MIGRATION_SQL,
    "CREATE TABLE profiles (subject TEXT PRIMARY KEY); INSERT INTO profiles VALUES ('alice'), ('bob');",
];

pub enum TestDatabase {
    Cloned(PostgresTestDatabase),
    Container(Box<PostgresTestContainer>),
}

impl TestDatabase {
    pub fn connection_url(&self) -> &str {
        match self {
            Self::Cloned(database) => database.connection_url(),
            Self::Container(container) => container.connection_url(),
        }
    }
}

fn shared_server_url() -> Option<String> {
    if std::env::var("BAUKIT_TEST_DATABASE_URL")
        .ok()
        .is_some_and(|value| !value.is_empty())
    {
        return None;
    }
    std::env::var(SHARED_SERVER_URL_VAR)
        .ok()
        .filter(|value| !value.is_empty())
}

async fn apply_migrations(url: &str) -> Result<(), sqlx::Error> {
    let mut connection = PgConnection::connect(url).await?;
    for migration in MIGRATIONS {
        sqlx::raw_sql(migration).execute(&mut connection).await?;
    }
    connection.close().await
}

async fn clone_from_shared_template(server_url: &str) -> Result<TestDatabase, Box<dyn Error>> {
    let databases = PostgresTestDatabases::new(server_url);
    let template_name = PostgresDatabaseName::new(TEMPLATE_NAME)?;
    let mut admin = PgConnection::connect(server_url).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEMPLATE_LOCK_KEY)
        .execute(&mut admin)
        .await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(template_name.as_str())
            .fetch_one(&mut admin)
            .await?;
    if !exists {
        let staging = databases.create().await?;
        apply_migrations(staging.connection_url()).await?;
        let rename = format!(
            "ALTER DATABASE \"{}\" RENAME TO \"{}\"",
            staging.name(),
            template_name.as_str()
        );
        sqlx::query(AssertSqlSafe(rename))
            .execute(&mut admin)
            .await?;
        drop(staging);
    }
    let cloned = databases.create_from_template(&template_name).await?;
    let _ = admin.close().await;
    Ok(TestDatabase::Cloned(cloned))
}

pub async fn migrated_database() -> Result<TestDatabase, Box<dyn Error>> {
    if let Some(server_url) = shared_server_url() {
        return clone_from_shared_template(&server_url).await;
    }
    let container = baukit_test::start_postgres().await?;
    apply_migrations(container.connection_url()).await?;
    Ok(TestDatabase::Container(Box::new(container)))
}

pub async fn database() -> Result<(TestDatabase, PgPool, PostgresErasureStore), Box<dyn Error>> {
    let guard = migrated_database().await?;
    let pool = PgPool::connect(guard.connection_url()).await?;
    let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
    Ok((guard, pool, store))
}
