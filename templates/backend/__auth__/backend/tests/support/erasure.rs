use std::{error::Error, sync::Arc, time::Duration};

use baukit_audit::NoAuditEvents;
use baukit_erasure::{
    ErasureHashKeys, ErasureService, IdentityRetention, PostgresErasureStore,
    test_support::{started_hash_keys, test_root_key},
};
use baukit_test::{FakeIdentityAccountDeleter, PostgresTestContainer};
use sqlx::PgPool;

use crate::support::{database, ports::TestAuditEvents};

use {{ context.app_crate }}_api::ErasureApi;
use {{ context.app_crate }}_bin::profile_erasure;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;

pub type FixtureErasureApi =
    ErasureApi<Arc<FakeIdentityAccountDeleter>, PostgresProfileErasure, TestAuditEvents>;

pub struct ErasureFixture {
    pub erasure: FixtureErasureApi,
    pub container: PostgresTestContainer,
}

pub async fn erasure_fixture() -> Result<ErasureFixture, Box<dyn Error>> {
    let (container, pool) = database::start().await?;
    started_hash_keys(&pool).await?;
    Ok(ErasureFixture {
        erasure: erasure_api(pool)?,
        container,
    })
}

/// The erasure API over `pool`, with a fake identity deleter. An erasure needs
/// [`started_hash_keys`] on the same database first.
pub fn erasure_api(pool: PgPool) -> Result<FixtureErasureApi, Box<dyn Error>> {
    let hash_keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    let store = PostgresErasureStore::new(pool.clone(), hash_keys);
    Ok(ErasureApi {
        service: ErasureService::new(
            store,
            IdentityRetention::Delete {
                deleter: Arc::new(FakeIdentityAccountDeleter::default()),
                provider_id: "keycloak".into(),
                inline_timeout: Duration::from_secs(1),
                max_attempts: 3,
            },
        )?
        .with_audit_events(TestAuditEvents::None(NoAuditEvents)),
        product: Arc::new(profile_erasure(pool)?),
    })
}
