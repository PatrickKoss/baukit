use std::collections::BTreeMap;

use baukit_suite::platform::*;
use baukit_test::{assert_entitlement_cache_conformance, check_entitlement_cache_conformance};

const SUBJECT: &str = "suite-test|alice";
const PRODUCT: &str = "suite-test";

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn the_in_memory_cache_orders_answers() {
    let cache = InMemoryEntitlementCache::default();
    assert_entitlement_cache_conformance(&cache, &mut EventContext::detached(), SUBJECT, PRODUCT)
        .await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_postgres_cache_orders_answers() -> TestResult {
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

/// Orders by revision, except that an answer replaces the free row its pull began with.
#[derive(Default)]
struct RevisionOrder(tokio::sync::Mutex<BTreeMap<(String, String), EntitlementSnapshot>>);
impl EntitlementCache for RevisionOrder {
    async fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        let row = self.retained(subject, product_id).await?;
        Ok(row.filter(|row| now < row.valid_until))
    }
    async fn retained(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        let rows = self.0.lock().await;
        Ok(rows.get(&(subject.into(), product_id.into())).cloned())
    }
    async fn revision(&self, subject: &str, product_id: &str) -> Result<u64, PlatformError> {
        let row = self.retained(subject, product_id).await?;
        Ok(row.map_or(0, |row| row.revision))
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        self.0.lock().await.retain(|(owner, _), _| owner != subject);
        Ok(())
    }
    async fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> Result<(), PlatformError> {
        let expired = EntitlementSnapshot {
            subject: subject.into(),
            product_id: product_id.into(),
            tier: "free".into(),
            features: Vec::new(),
            revision,
            valid_until: 0,
            grace_until: None,
        };
        let mut rows = self.0.lock().await;
        let row = rows
            .entry((subject.into(), product_id.into()))
            .or_insert_with(|| expired.clone());
        if row.revision < revision {
            *row = expired;
        }
        Ok(())
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        self.store_after(None, snapshot).await
    }
    async fn store_after(
        &self,
        seen: Option<&EntitlementSnapshot>,
        snapshot: &EntitlementSnapshot,
    ) -> Result<(), PlatformError> {
        let is_free = |row: &EntitlementSnapshot| row.tier == "free" && row.features.is_empty();
        let seen = seen.filter(|seen| is_free(seen));
        let repeats =
            seen.is_some_and(|seen| is_free(snapshot) && seen.revision == snapshot.revision);
        let mut rows = self.0.lock().await;
        let key = (snapshot.subject.clone(), snapshot.product_id.clone());
        if rows.get(&key).is_none_or(|stored| {
            seen == Some(stored)
                || !repeats
                    && (stored.revision, stored.valid_until)
                        < (snapshot.revision, snapshot.valid_until)
        }) {
            rows.insert(key, snapshot.clone());
        }
        Ok(())
    }
    async fn store_after_in_context(
        &self,
        seen: Option<&EntitlementSnapshot>,
        snapshot: &EntitlementSnapshot,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.store_after(seen, snapshot).await
    }
}

#[tokio::test]
async fn a_cache_that_only_orders_by_revision_fails_the_check() {
    let error = check_entitlement_cache_conformance(
        &RevisionOrder::default(),
        &mut EventContext::detached(),
        SUBJECT,
        PRODUCT,
    )
    .await
    .expect_err("a revision does not order a free answer");
    assert_eq!(error.scenario, "late free answer after a purchase");
}

/// Random pulls that began with any row the cache held before leave both caches with the same row.
/// The rows of two contested caches differ only in their random `valid_until`.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn memory_and_postgres_agree_on_the_order_of_pulls() -> TestResult {
    use proptest::strategy::{Strategy as _, ValueTree as _};
    const CASES: usize = 60;
    let database = baukit_test::start_postgres().await?;
    let pool = sqlx::PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let postgres = PostgresEntitlementCache::new(pool);
    let pull = (0..4_u64, 1..4_i64, proptest::bool::ANY, 0..4_usize);
    let strategy = proptest::collection::vec(pull, 1..16);
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let comparable = |row: Option<EntitlementSnapshot>| {
        row.map(|row| EntitlementSnapshot {
            valid_until: row.valid_until.max(-1),
            ..row
        })
    };
    let mut contested = 0;
    for case in 0..CASES {
        let subject = format!("{SUBJECT}-{case}");
        let memory = InMemoryEntitlementCache::default();
        let mut rows = vec![(None, None)];
        let pulls = strategy
            .new_tree(&mut runner)
            .map_err(|reason| reason.to_string())?
            .current();
        for (revision, valid_until, free, age) in pulls {
            let answer = EntitlementSnapshot {
                subject: subject.clone(),
                product_id: PRODUCT.into(),
                tier: if free { "free" } else { "premium" }.into(),
                features: if free { vec![] } else { vec!["sync".into()] },
                revision,
                valid_until,
                grace_until: (revision == 2).then_some(valid_until),
            };
            let (in_memory, in_postgres): &(Option<_>, Option<_>) =
                &rows[(rows.len() - 1).saturating_sub(age)];
            memory.store_after(in_memory.as_ref(), &answer).await?;
            postgres.store_after(in_postgres.as_ref(), &answer).await?;
            let row = (
                memory.retained(&subject, PRODUCT).await?,
                postgres.retained(&subject, PRODUCT).await?,
            );
            assert_eq!(comparable(row.0.clone()), comparable(row.1.clone()));
            contested += usize::from(row.0.as_ref().is_some_and(|row| row.valid_until < 0));
            rows.push(row);
        }
    }
    assert!(contested > CASES, "only {contested} contested rows");
    Ok(())
}
