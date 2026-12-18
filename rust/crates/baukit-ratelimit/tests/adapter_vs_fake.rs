#![cfg(test)]
//! Holds `InMemoryRateLimitStore` equal to `RedisRateLimitStore` on generated command streams.

use std::{
    error::Error,
    time::{Duration, SystemTime},
};

use baukit_ratelimit::{
    AmountBudgetStore, InMemoryRateLimitStore, Quota, RateLimitStore, RedisRateLimitStore,
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};

type TestError = Box<dyn Error + Send + Sync>;

const QUOTA_KEYS: [&str; 2] = ["rl:group:df:a", "rl:group:df:b"];
const BUDGET_KEYS: [&str; 2] = ["amount-budget:df:0:a", "amount-budget:df:0:b"];
const QUOTAS: [(u64, u64); 2] = [(3, 1), (5, 0)];
const QUOTA_PERIOD: Duration = Duration::from_secs(36_000);
const BUDGET_WINDOW: Duration = Duration::from_secs(3_600);
const MAX_AMOUNT: u64 = 12;
const LIMITS: [u64; 2] = [10, 20];

#[derive(Clone, Copy, Debug)]
enum Command {
    Check {
        key: usize,
        quota: usize,
    },
    Consume {
        key: usize,
        amount: u64,
        limit: usize,
    },
    Release {
        key: usize,
        amount: u64,
        limit: usize,
    },
}

fn generate(rng: &mut DifferentialRng) -> Command {
    match rng.below(3) {
        0 => Command::Check {
            key: rng.index(QUOTA_KEYS.len()),
            quota: rng.index(QUOTAS.len()),
        },
        1 => Command::Consume {
            key: rng.index(BUDGET_KEYS.len()),
            amount: rng.below(MAX_AMOUNT),
            limit: rng.index(LIMITS.len()),
        },
        _ => Command::Release {
            key: rng.index(BUDGET_KEYS.len()),
            amount: rng.below(MAX_AMOUNT),
            limit: rng.index(LIMITS.len()),
        },
    }
}

/// One store plus the fixed instants of its amount-budget window.
struct Driver<S> {
    store: S,
    now: SystemTime,
    reset_at: SystemTime,
}

impl<S> Driver<S> {
    fn new(store: S) -> Self {
        let now = SystemTime::now();
        Self {
            store,
            now,
            reset_at: now + BUDGET_WINDOW,
        }
    }
}

/// What a caller observes. The token bucket refills by each adapter's own clock, so a
/// limited decision is compared by whether it waits, not by how long: see
/// `InMemoryRateLimitStore`. The quota period is long enough that no whole token refills
/// during a stream.
#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Decision {
        allowed: bool,
        remaining: u64,
        waits: bool,
    },
    Budget {
        allowed: bool,
        remaining: u64,
    },
    Failed,
}

impl<S: RateLimitStore + AmountBudgetStore> DifferentialSubject<Command> for Driver<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let budget = |result: Result<baukit_ratelimit::AmountBudgetStoreDecision, _>| {
            result.map_or(Observed::Failed, |decision| Observed::Budget {
                allowed: decision.allowed,
                remaining: decision.remaining,
            })
        };
        match *command {
            Command::Check { key, quota } => {
                let (requests, burst) = QUOTAS[quota];
                let Ok(quota) = Quota::new(requests, QUOTA_PERIOD, burst) else {
                    return Observed::Failed;
                };
                self.store
                    .check_and_consume(QUOTA_KEYS[key], quota)
                    .await
                    .map_or(Observed::Failed, |decision| Observed::Decision {
                        allowed: decision.allowed,
                        remaining: decision.remaining,
                        waits: !decision.retry_after.is_zero(),
                    })
            }
            Command::Consume { key, amount, limit } => budget(
                self.store
                    .check_and_consume_amount(
                        BUDGET_KEYS[key],
                        amount,
                        LIMITS[limit],
                        self.now,
                        self.reset_at,
                    )
                    .await,
            ),
            Command::Release { key, amount, limit } => budget(
                self.store
                    .release_amount(
                        BUDGET_KEYS[key],
                        amount,
                        LIMITS[limit],
                        self.now,
                        self.reset_at,
                    )
                    .await,
            ),
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_redis_on_generated_streams() -> Result<(), TestError> {
    let fixture = baukit_test::start_redis().await?;
    let connected = RedisRateLimitStore::connect(fixture.connection_url()).await?;
    let mut run = 0_u64;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            run += 1;
            let store = connected
                .clone()
                .with_key_namespace(&format!("df{run}:"))
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(Driver::new(store))
        },
        async || Ok::<_, String>(Driver::new(InMemoryRateLimitStore::default())),
    )
    .await;
    Ok(())
}
