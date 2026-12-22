use baukit_suite::platform::*;
use baukit_test::{assert_entitlement_cache_conformance, check_entitlement_cache_conformance};

const SUBJECT: &str = "suite-test|alice";
const PRODUCT: &str = "suite-test";

#[tokio::test]
async fn the_in_memory_cache_orders_answers() {
    let cache = InMemoryEntitlementCache::default();
    assert_entitlement_cache_conformance(&cache, &mut EventContext::detached(), SUBJECT, PRODUCT)
        .await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_postgres_cache_orders_answers() -> Result<(), Box<dyn std::error::Error + Send + Sync>>
{
    let database = baukit_test::start_postgres().await?;
    let pool = sqlx::PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let mut connection = pool.acquire().await?;
    let mut context = EventContext::with_postgres(&mut connection);
    let cache = PostgresEntitlementCache::new(pool);
    assert_entitlement_cache_conformance(&cache, &mut context, SUBJECT, PRODUCT).await;
    Ok(())
}

#[derive(Default)]
struct DefaultMethods(InMemoryEntitlementCache);
impl EntitlementCache for DefaultMethods {
    async fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        self.0.get(subject, product_id, now).await
    }
    async fn retained(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        self.0.retained(subject, product_id).await
    }
    async fn revision(&self, subject: &str, product_id: &str) -> Result<u64, PlatformError> {
        self.0.revision(subject, product_id).await
    }
    async fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> Result<(), PlatformError> {
        self.0.require_revision(subject, product_id, revision).await
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        self.0.forget(subject).await
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        self.0.store(snapshot).await
    }
}

#[tokio::test]
async fn a_cache_with_the_default_methods_fails_the_check() {
    let cache = DefaultMethods::default();
    let error = check_entitlement_cache_conformance(
        &cache,
        &mut EventContext::detached(),
        SUBJECT,
        PRODUCT,
    )
    .await
    .expect_err("the defaults keep the free row");
    assert_eq!(
        error.scenario,
        "purchase after a free row with a higher revision"
    );
}
