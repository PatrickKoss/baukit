#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! Three workers share one delivery claim, as scheduled sends do: claim, send, and release only
//! what the provider certainly did not take. A release may lose its answer, and the worker then
//! repeats it. Each seed writes `SendOnce/<test>-<seed>.ndjson` under `BAUKIT_TRACE_DIR`, which
//! `models/trace-check.sh` checks against `SendOnceTrace.tla`.

use std::{error::Error, num::NonZeroU32, path::PathBuf};

use baukit_push::{
    ClaimToken, DeliveryClaim, DeliveryClaimStore, DeliveryKind, MemoryDeliveryClaimStore,
    PostgresDeliveryClaimStore,
};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink, trace_event};
use jiff::{Timestamp, civil::Date};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "SendOnce";
const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
const SEEDS: u64 = 12;
const STEPS: usize = 40;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::new(10).expect("ten is not zero");

#[tokio::test]
async fn memory_claims_trace_matches_the_model() -> Result<(), TestError> {
    let mut accepted = 0;
    for seed in 1..=SEEDS {
        let store = MemoryDeliveryClaimStore::new();
        accepted += run_day("send_once_memory", seed, &store, |claim| {
            std::future::ready(Ok(store.is_claimed(&claim)))
        })
        .await?;
    }
    assert!(accepted > 0, "no seed sent a message");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_claims_trace_matches_the_model() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let store = PostgresDeliveryClaimStore::new(pool.clone());
    let mut accepted = 0;
    for seed in 1..=SEEDS {
        accepted += run_day("send_once_postgres", seed, &store, |claim| {
            stored(&pool, claim)
        })
        .await?;
    }
    assert!(accepted > 0, "no seed sent a message");
    Ok(())
}

async fn stored(pool: &PgPool, claim: DeliveryClaim) -> Result<bool, TestError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM push_delivery_claims WHERE owner_id = $1 AND kind = $2)",
    )
    .bind(claim.owner_id)
    .bind(claim.kind.as_str())
    .fetch_one(pool)
    .await?)
}

#[derive(Clone, Copy, Default)]
enum Worker {
    #[default]
    Idle,
    Claimed(ClaimToken),
    Releasing(ClaimToken),
}

/// Runs one local date and returns how many messages the provider took.
async fn run_day<S, P, F>(test: &str, seed: u64, store: &S, is_held: P) -> Result<u32, TestError>
where
    S: DeliveryClaimStore,
    P: Fn(DeliveryClaim) -> F,
    F: Future<Output = Result<bool, TestError>>,
{
    let sink = SelectedTraceSink::from_env(TraceRun::new(test, seed)?);
    let date = Date::new(2026, 9, 27)?;
    let claim = DeliveryClaim::new(Uuid::new_v4(), date, DeliveryKind::new("daily_reminder")?);
    let mut draws = Draws(seed);
    let mut workers = [Worker::Idle; WORKERS.len()];
    let mut accepted = 0_u32;

    for _ in 0..STEPS {
        let slot = draws.below(WORKERS.len());
        let name = WORKERS[slot];
        let crashes = draws.below(8) == 0;
        workers[slot] = match workers[slot] {
            Worker::Claimed(_) | Worker::Releasing(_) if crashes => {
                trace_event!(sink, model: MODEL, node: name, event: "Crash",
                    args: { worker: name }, state: {});
                Worker::Idle
            }
            Worker::Idle => {
                let token = store.claim(claim.clone(), Timestamp::UNIX_EPOCH).await?;
                trace_event!(sink, model: MODEL, node: name, event: "Claim",
                    args: { worker: name },
                    state: { won: token.is_some(), held: is_held(claim.clone()).await? });
                token.map_or(Worker::Idle, Worker::Claimed)
            }
            Worker::Claimed(_) if draws.below(5) == 0 => {
                accepted += 1;
                trace_event!(sink, model: MODEL, node: name, event: "SendAccepted",
                    args: { worker: name }, state: { accepted: accepted });
                Worker::Idle
            }
            Worker::Claimed(token) => {
                trace_event!(sink, model: MODEL, node: name, event: "SendRefused",
                    args: { worker: name }, state: { accepted: accepted });
                Worker::Releasing(token)
            }
            Worker::Releasing(token) => {
                let answered = draws.below(2) == 0;
                store.release(claim.clone(), token).await?;
                trace_event!(sink, model: MODEL, node: name, event: "Release",
                    args: { worker: name, answered: answered },
                    state: { held: is_held(claim.clone()).await? });
                if answered {
                    Worker::Idle
                } else {
                    Worker::Releasing(token)
                }
            }
        };
    }

    trace_event!(sink, model: MODEL, node: "clock", event: "EndDay", args: {}, state: {});
    store.purge(date.tomorrow()?, PURGE_LIMIT).await?;
    trace_event!(sink, model: MODEL, node: "maintenance", event: "Purge",
        args: {}, state: { held: is_held(claim).await? });
    sink.finish().await?;
    assert!(accepted <= 1, "seed {seed} sent {accepted} messages");
    Ok(accepted)
}

/// SplitMix64, so a seed names the same schedule on every run.
struct Draws(u64);

impl Draws {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^= mixed >> 31;
        usize::try_from(mixed % u64::try_from(bound).expect("small bound")).expect("below bound")
    }
}
