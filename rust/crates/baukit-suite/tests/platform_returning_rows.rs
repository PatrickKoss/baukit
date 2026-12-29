//! Free rows that look the same again while a pull holds its answer.
//!
//! A pull begins at a free row and gets the answer "paid". Before the answer arrives the plan ends,
//! and other writes leave a row that equals the first one. The held answer is older than that row.

use std::error::Error;

use baukit_suite::platform::*;
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const SUBJECT: &str = "suite|person";
const PRODUCT: &str = "bv";
const NOW: i64 = 1_800_000_000;
const TICKET_END: i64 = NOW + 600;
const FREE_END: i64 = NOW + FREE_CACHE_TTL_SECONDS;

fn free(revision: u64, valid_until: i64) -> EntitlementSnapshot {
    EntitlementSnapshot {
        subject: SUBJECT.into(),
        product_id: PRODUCT.into(),
        tier: "free".into(),
        features: Vec::new(),
        revision,
        valid_until,
        grace_until: None,
    }
}
fn paid(revision: u64) -> EntitlementSnapshot {
    EntitlementSnapshot {
        tier: "pro".into(),
        features: vec!["bv.privacy".into()],
        ..free(revision, TICKET_END)
    }
}

struct World<C>(C);
impl<C: EntitlementCache> World<C> {
    /// Stores the answer of a pull that begins now.
    async fn answer(&self, answer: &EntitlementSnapshot) -> TestResult {
        let seen = self.0.stored(SUBJECT, PRODUCT).await?;
        Ok(self.0.store_after(seen.as_ref(), answer).await?)
    }
    /// Stores the answer of a pull that began before there was a row.
    async fn late(&self, answer: &EntitlementSnapshot) -> TestResult {
        Ok(self.0.store_after(None, answer).await?)
    }
    async fn the_held_answer_gives_no_plan(
        &self,
        first: EntitlementSnapshot,
        between: impl AsyncFnOnce() -> TestResult,
    ) -> TestResult {
        self.late(&first).await?;
        let seen = self.0.stored(SUBJECT, PRODUCT).await?;
        between().await?;
        assert_eq!(self.0.retained(SUBJECT, PRODUCT).await?, Some(first));
        self.0.store_after(seen.as_ref(), &paid(2)).await?;
        let served = self.0.get(SUBJECT, PRODUCT, NOW).await?;
        assert_eq!(served.filter(|row| row.tier != "free"), None);
        Ok(())
    }

    async fn after_a_contested_row(&self) -> TestResult {
        let first = free(1, FREE_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || {
            self.late(&paid(1)).await?;
            self.answer(&first).await
        })
        .await
    }
    async fn after_a_late_answer_of_the_same_second(&self) -> TestResult {
        let first = free(1, TICKET_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || {
            self.answer(&free(1, FREE_END)).await?;
            self.late(&first).await
        })
        .await
    }
    async fn after_the_same_ticket_again(&self) -> TestResult {
        let first = free(1, TICKET_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || {
            self.answer(&free(1, FREE_END)).await?;
            Ok(self.0.store(&first).await?)
        })
        .await
    }
    async fn after_a_deleted_row(&self) -> TestResult {
        let first = free(1, FREE_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || {
            self.0.forget(SUBJECT).await?;
            self.answer(&first).await
        })
        .await
    }
    async fn after_a_paid_row(&self) -> TestResult {
        let first = free(1, FREE_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || {
            self.answer(&paid(0)).await?;
            self.answer(&first).await
        })
        .await
    }
    async fn after_the_same_answer_again(&self) -> TestResult {
        let first = free(1, FREE_END);
        self.the_held_answer_gives_no_plan(first.clone(), async || self.answer(&first).await)
            .await
    }
}

macro_rules! in_both_caches {
    ($($name:ident),+ $(,)?) => {
        mod in_memory {
            use super::*;
            $(#[tokio::test]
            async fn $name() -> TestResult {
                World(InMemoryEntitlementCache::default()).$name().await
            })+
        }
        mod in_postgres {
            use super::*;
            $(#[tokio::test]
            #[ignore = "requires Docker PostgreSQL"]
            async fn $name() -> TestResult {
                let database = baukit_test::start_postgres().await?;
                let pool = PgPool::connect(database.connection_url()).await?;
                sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
                World(PostgresEntitlementCache::without_accounts(pool)).$name().await
            })+
        }
    };
}
in_both_caches!(
    after_a_contested_row,
    after_a_late_answer_of_the_same_second,
    after_the_same_ticket_again,
    after_a_deleted_row,
    after_a_paid_row,
    after_the_same_answer_again,
);

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_transaction_that_writes_the_row_twice_overtakes_a_pull() -> TestResult {
    let database = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let world = World(PostgresEntitlementCache::without_accounts(pool.clone()));
    let first = free(1, FREE_END);
    world
        .the_held_answer_gives_no_plan(first.clone(), async || {
            let mut transaction = pool.begin().await?;
            let mut context = EventContext::with_postgres(&mut transaction);
            let cache = &world.0;
            cache
                .store_after_in_context(None, &paid(1), &mut context)
                .await?;
            let before = cache.stored(SUBJECT, PRODUCT).await?;
            assert_eq!(before.map(|row| row.snapshot), Some(first.clone()));
            PostgresEntitlementCache::forget_in_transaction(SUBJECT, &mut transaction).await?;
            let mut context = EventContext::with_postgres(&mut transaction);
            cache
                .store_after_in_context(None, &first, &mut context)
                .await?;
            Ok(transaction.commit().await?)
        })
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_restored_row_makes_the_next_read_ask_the_hub() -> TestResult {
    let database = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(database.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    let world = World(PostgresEntitlementCache::without_accounts(pool.clone()));
    world.late(&free(1, FREE_END)).await?;
    let seen = world.0.stored(SUBJECT, PRODUCT).await?;
    sqlx::raw_sql(
        "CREATE TABLE backup AS TABLE platform_entitlement_cache; \
         DELETE FROM platform_entitlement_cache; \
         INSERT INTO platform_entitlement_cache SELECT * FROM backup",
    )
    .execute(&pool)
    .await?;
    world.0.store_after(seen.as_ref(), &paid(2)).await?;
    assert_eq!(world.0.get(SUBJECT, PRODUCT, NOW).await?, None);
    world.answer(&paid(2)).await?;
    assert_eq!(world.0.get(SUBJECT, PRODUCT, NOW).await?, Some(paid(2)));
    Ok(())
}
