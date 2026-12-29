#![cfg(test)]
#![cfg(feature = "platform")]
//! Holds `InMemoryEntitlementCache` equal to `PostgresEntitlementCache` on generated command
//! streams.

use baukit_suite::platform::{
    EntitlementCache, EntitlementSnapshot, InMemoryEntitlementCache, PLATFORM_MIGRATION_SQL,
    PostgresEntitlementCache,
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use sqlx::PgPool;

const SUBJECTS: [&str; 2] = ["suite|person-0", "suite|person-1"];
const PRODUCTS: [&str; 2] = ["product-0", "product-1"];
const TIERS: [&str; 2] = ["free", "pro"];
const REVISIONS: u64 = 4;
const SECONDS: u64 = 6;

#[derive(Clone, Debug)]
enum Command {
    Store {
        subject: usize,
        product: usize,
        tier: usize,
        revision: u64,
        valid_until: i64,
        grace: bool,
    },
    Get {
        subject: usize,
        product: usize,
        now: i64,
    },
    Retained {
        subject: usize,
        product: usize,
    },
    Revision {
        subject: usize,
        product: usize,
    },
    RequireRevision {
        subject: usize,
        product: usize,
        revision: u64,
    },
    Forget(usize),
}

#[derive(Debug, PartialEq)]
enum Observed {
    Stored,
    Required,
    Snapshot(Option<EntitlementSnapshot>),
    Revision(u64),
    Forgotten,
    Failed,
}

fn second(rng: &mut DifferentialRng) -> i64 {
    i64::try_from(rng.below(SECONDS)).unwrap_or(0)
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let subject = rng.index(SUBJECTS.len());
    let product = rng.index(PRODUCTS.len());
    match rng.below(10) {
        0..=3 => Command::Store {
            subject,
            product,
            tier: rng.index(TIERS.len()),
            revision: rng.below(REVISIONS),
            valid_until: second(rng),
            grace: rng.chance(1, 2),
        },
        4 | 5 => Command::Get {
            subject,
            product,
            now: second(rng),
        },
        6 => Command::Retained { subject, product },
        7 => Command::Revision { subject, product },
        8 => Command::RequireRevision {
            subject,
            product,
            revision: rng.below(REVISIONS),
        },
        _ => Command::Forget(subject),
    }
}

fn snapshot(
    subject: usize,
    product: usize,
    tier: usize,
    revision: u64,
    valid_until: i64,
    grace: bool,
) -> EntitlementSnapshot {
    EntitlementSnapshot {
        subject: SUBJECTS[subject].into(),
        product_id: PRODUCTS[product].into(),
        tier: TIERS[tier].into(),
        features: vec![format!("feature-{tier}"), "export".into()],
        revision,
        valid_until,
        grace_until: grace.then_some(valid_until + 1),
    }
}

struct Subject<C>(C);

impl<C: EntitlementCache> DifferentialSubject<Command> for Subject<C> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let observed = match *command {
            Command::Store {
                subject,
                product,
                tier,
                revision,
                valid_until,
                grace,
            } => {
                let snapshot = snapshot(subject, product, tier, revision, valid_until, grace);
                self.0.store(&snapshot).await.map(|()| Observed::Stored)
            }
            Command::Get {
                subject,
                product,
                now,
            } => self
                .0
                .get(SUBJECTS[subject], PRODUCTS[product], now)
                .await
                .map(Observed::Snapshot),
            Command::Retained { subject, product } => self
                .0
                .retained(SUBJECTS[subject], PRODUCTS[product])
                .await
                .map(Observed::Snapshot),
            Command::Revision { subject, product } => self
                .0
                .revision(SUBJECTS[subject], PRODUCTS[product])
                .await
                .map(Observed::Revision),
            Command::RequireRevision {
                subject,
                product,
                revision,
            } => self
                .0
                .require_revision(SUBJECTS[subject], PRODUCTS[product], revision)
                .await
                .map(|()| Observed::Required),
            Command::Forget(subject) => self
                .0
                .forget(SUBJECTS[subject])
                .await
                .map(|()| Observed::Forgotten),
        };
        observed.unwrap_or(Observed::Failed)
    }
}

async fn emptied(pool: &PgPool) -> Result<Subject<PostgresEntitlementCache>, sqlx::Error> {
    sqlx::query("TRUNCATE platform_entitlement_cache")
        .execute(pool)
        .await?;
    Ok(Subject(PostgresEntitlementCache::without_accounts(
        pool.clone(),
    )))
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn memory_cache_matches_postgres_on_generated_streams()
-> Result<(), Box<dyn std::error::Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(PLATFORM_MIGRATION_SQL).execute(&pool).await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || emptied(&pool).await,
        async || Ok(Subject(InMemoryEntitlementCache::default())),
    )
    .await;
    Ok(())
}
