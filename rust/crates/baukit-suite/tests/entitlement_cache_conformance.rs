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
    let cache = PostgresEntitlementCache::without_accounts(pool);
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
    async fn stored(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<StoredEntitlement>, PlatformError> {
        self.0.stored(subject, product_id).await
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

/// Calls a row unchanged when `unchanged` says so about the row that the pull began with and the
/// present one, and otherwise follows the memory cache. With `by_revision` the revision orders every
/// answer to a pull that began with another row.
struct Comparing {
    rows: InMemoryEntitlementCache,
    unchanged: fn(&StoredEntitlement, &StoredEntitlement) -> bool,
    by_revision: bool,
}
impl EntitlementCache for Comparing {
    async fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        self.rows.get(subject, product_id, now).await
    }
    async fn stored(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<StoredEntitlement>, PlatformError> {
        self.rows.stored(subject, product_id).await
    }
    async fn revision(&self, subject: &str, product_id: &str) -> Result<u64, PlatformError> {
        self.rows.revision(subject, product_id).await
    }
    async fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> Result<(), PlatformError> {
        self.rows
            .require_revision(subject, product_id, revision)
            .await
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        self.rows.forget(subject).await
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        self.rows.store(snapshot).await
    }
    async fn store_after(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
    ) -> Result<(), PlatformError> {
        let row = self
            .rows
            .stored(&snapshot.subject, &snapshot.product_id)
            .await?;
        let unchanged = seen
            .zip(row.as_ref())
            .is_some_and(|(seen, row)| (self.unchanged)(seen, row));
        if self.by_revision && !unchanged {
            return self.rows.store(snapshot).await;
        }
        let seen = if unchanged { row.as_ref() } else { None };
        self.rows.store_after(seen, snapshot).await
    }
    async fn store_after_in_context(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.store_after(seen, snapshot).await
    }
}

async fn failed_scenario(
    unchanged: fn(&StoredEntitlement, &StoredEntitlement) -> bool,
    by_revision: bool,
) -> Option<&'static str> {
    let cache = Comparing {
        rows: InMemoryEntitlementCache::default(),
        unchanged,
        by_revision,
    };
    check_entitlement_cache_conformance(&cache, &mut EventContext::detached(), SUBJECT, PRODUCT)
        .await
        .err()
        .map(|error| error.scenario)
}

#[tokio::test]
async fn only_the_version_says_whether_a_row_is_unchanged() {
    assert_eq!(
        failed_scenario(|seen, row| seen.version == row.version, false).await,
        None
    );
    assert_eq!(
        failed_scenario(|seen, row| seen.snapshot == row.snapshot, false).await,
        Some("late free answer after a purchase")
    );
    let by_content_except_contested = |seen: &StoredEntitlement, row: &StoredEntitlement| {
        let contested = row.snapshot.valid_until < 0;
        seen.version == row.version || !contested && seen.snapshot == row.snapshot
    };
    assert_eq!(
        failed_scenario(by_content_except_contested, false).await,
        Some("the row of the pull returns after a contested row")
    );
}

#[tokio::test]
async fn a_cache_that_only_orders_by_revision_fails_the_check() {
    assert_eq!(
        failed_scenario(|seen, row| seen.version == row.version, true).await,
        Some("late free answer after a purchase")
    );
}

/// Random pulls that began with any row the cache held before leave both caches with the same row.
#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn memory_and_postgres_agree_on_the_order_of_pulls() -> TestResult {
    use proptest::strategy::{Strategy as _, ValueTree as _};
    const CASES: usize = 60;
    let database = baukit_test::start_postgres().await?;
    let pool = sqlx::PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let postgres = PostgresEntitlementCache::without_accounts(pool);
    let pull = (0..4_u64, 1..4_i64, proptest::bool::ANY, 0..4_usize);
    let strategy = proptest::collection::vec(pull, 1..16);
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let snapshot = |row: &Option<StoredEntitlement>| row.clone().map(|row| row.snapshot);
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
                memory.stored(&subject, PRODUCT).await?,
                postgres.stored(&subject, PRODUCT).await?,
            );
            assert_eq!(snapshot(&row.0), snapshot(&row.1));
            contested += usize::from(
                row.0
                    .as_ref()
                    .is_some_and(|row| row.snapshot.valid_until < 0),
            );
            rows.push(row);
        }
    }
    assert!(contested > CASES, "only {contested} contested rows");
    Ok(())
}
