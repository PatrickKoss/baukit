use baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL;
use baukit_erasure::{
    POSTGRES_MIGRATION_SQL, PostgresErasureStore, test_support::started_hash_keys,
};
use baukit_test::PostgresTestContainer;
use sqlx::PgPool;
use std::error::Error;

pub async fn database()
-> Result<(PostgresTestContainer, PgPool, PostgresErasureStore), Box<dyn Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [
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
        DATA_KEYS_MIGRATION_SQL,
        POSTGRES_MIGRATION_SQL,
        baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
        baukit_erasure::POSTGRES_OPERATION_ID_GUARD_MIGRATION_SQL,
        baukit_erasure::POSTGRES_OPERATION_REQUEUE_MIGRATION_SQL,
        baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
        baukit_erasure::POSTGRES_JOB_TRIGGER_MIGRATION_SQL,
        "CREATE TABLE profiles (subject TEXT PRIMARY KEY); INSERT INTO profiles VALUES ('alice'), ('bob');",
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
    Ok((container, pool, store))
}
