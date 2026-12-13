use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use baukit_erasure::{
    ErasureHashKeys, ErasureService, IdentityRetention, PostgresErasureStore,
    test_support::{started_hash_keys, test_root_key},
};
use baukit_test::{FakeIdentityAccountDeleter, PostgresTestContainer};
use sqlx::PgPool;

use {{ context.app_crate }}_api::ErasureApi;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;

pub type FixtureErasureApi = ErasureApi<Arc<FakeIdentityAccountDeleter>, PostgresProfileErasure>;

pub struct ErasureFixture {
    pub erasure: FixtureErasureApi,
    _container: PostgresTestContainer,
}

pub async fn erasure_fixture() -> Result<ErasureFixture, Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let container = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = container
        .owner_connection_url()
        .ok_or("missing owner URL")?;
    let pool = PgPool::connect(owner_url).await?;
    started_hash_keys(&pool).await?;
    Ok(ErasureFixture {
        erasure: erasure_api(pool)?,
        _container: container,
    })
}

/// The erasure API over `pool`, with a fake identity deleter. An erasure needs
/// [`started_hash_keys`] on the same database first.
pub fn erasure_api(pool: PgPool) -> Result<FixtureErasureApi, Box<dyn Error>> {
    let hash_keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    let store = PostgresErasureStore::new(pool, hash_keys);
    Ok(ErasureApi {
        service: ErasureService::new(
            store,
            IdentityRetention::Delete {
                deleter: Arc::new(FakeIdentityAccountDeleter::default()),
                provider_id: "keycloak".into(),
                inline_timeout: Duration::from_secs(1),
                max_attempts: 3,
            },
        )?,
        product: Arc::new(PostgresProfileErasure::default()),
    })
}
