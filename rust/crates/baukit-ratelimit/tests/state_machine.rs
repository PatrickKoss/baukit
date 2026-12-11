#![cfg(test)]
//! Rate-limit stores as a proptest state machine.
//!
//! A reference model of token buckets and amount budgets runs beside a real
//! store: the in-memory store, and Redis under testcontainers. Transitions
//! consume a token, consume an amount, or release an amount, on one of a few
//! keys. Quotas refill once a day, so a case sees no refill and every bucket
//! is a plain counter. After each step the store's decision must match the
//! model's. A failure shrinks to the shortest diverging sequence.
use std::{
    cell::Cell,
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use baukit_ratelimit::{
    AmountBudgetStore, InMemoryRateLimitStore, Quota, RateLimitStore, RedisRateLimitStore,
};
use proptest::{
    prelude::*,
    test_runner::{Config, TestCaseError, TestError, TestRunner},
};
use proptest_state_machine::ReferenceStateMachine;
use tokio::runtime::Runtime;

const KEYS: usize = 3;
const REQUESTS_PER_DAY: u64 = 3;
const BURST: u64 = 2;
const CAPACITY: u64 = REQUESTS_PER_DAY + BURST;
const DAY: Duration = Duration::from_secs(86_400);
const AMOUNT_LIMIT: u64 = 10;
const MAX_AMOUNT: u64 = 6;
const STEPS: usize = 60;
const CASES: u32 = 64;

#[derive(Clone, Copy, Debug)]
enum Transition {
    Consume(usize),
    ConsumeAmount(usize, u64),
    Release(usize, u64),
}

/// The decision a step returns: whether it was allowed and what remains.
type Decision = (bool, u64);

#[derive(Clone, Debug)]
struct Model {
    tokens: [u64; KEYS],
    consumed: [u64; KEYS],
    expected: Decision,
}

struct Buckets;

impl ReferenceStateMachine for Buckets {
    type State = Model;
    type Transition = Transition;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model {
            tokens: [CAPACITY; KEYS],
            consumed: [0; KEYS],
            expected: (true, 0),
        })
        .boxed()
    }

    fn transitions(_: &Model) -> BoxedStrategy<Transition> {
        prop_oneof![
            2 => (0..KEYS).prop_map(Transition::Consume),
            2 => (0..KEYS, 0..=MAX_AMOUNT).prop_map(|(key, amount)| Transition::ConsumeAmount(key, amount)),
            1 => (0..KEYS, 0..=MAX_AMOUNT).prop_map(|(key, amount)| Transition::Release(key, amount)),
        ]
        .boxed()
    }

    fn apply(mut model: Model, transition: &Transition) -> Model {
        model.expected = match *transition {
            Transition::Consume(key) => model.tokens.get_mut(key).map_or((false, 0), |tokens| {
                let allowed = *tokens > 0;
                *tokens = tokens.saturating_sub(1);
                (allowed, *tokens)
            }),
            Transition::ConsumeAmount(key, amount) => {
                model.consumed.get_mut(key).map_or((false, 0), |consumed| {
                    let allowed = *consumed + amount <= AMOUNT_LIMIT;
                    if allowed {
                        *consumed += amount;
                    }
                    (allowed, AMOUNT_LIMIT - *consumed)
                })
            }
            Transition::Release(key, amount) => {
                model.consumed.get_mut(key).map_or((false, 0), |consumed| {
                    *consumed = consumed.saturating_sub(amount);
                    (true, AMOUNT_LIMIT - *consumed)
                })
            }
        };
        model
    }
}

#[test]
fn memory_store_matches_the_bucket_model() -> Result<(), Box<dyn Error>> {
    check(&Runtime::new()?, |_| Ok(InMemoryRateLimitStore::default()))
}

#[test]
#[ignore = "requires Docker; mandatory in the full local gate"]
fn redis_store_matches_the_bucket_model() -> Result<(), Box<dyn Error>> {
    let runtime = Runtime::new()?;
    let _context = runtime.enter();
    let fixture = runtime.block_on(baukit_test::start_redis())?;
    let store = runtime.block_on(RedisRateLimitStore::connect(fixture.connection_url()))?;
    check(&runtime, |_| Ok(store.clone()))
}

/// Runs the model against a fresh key space of the store `open` returns for each case.
fn check<S: RateLimitStore + AmountBudgetStore>(
    runtime: &Runtime,
    open: impl Fn(u64) -> Result<S, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let case = Cell::new(0_u64);
    let quota = Quota::new(REQUESTS_PER_DAY, DAY, BURST)?;
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        failure_persistence: None,
        ..Config::default()
    });
    let outcome = runner.run(
        &Buckets::sequential_strategy(1..=STEPS),
        |(model, transitions, seen)| {
            case.set(case.get() + 1);
            let store = open(case.get()).map_err(fail)?;
            runtime.block_on(run_case(
                &store,
                quota,
                case.get(),
                model,
                &transitions,
                seen,
            ))
        },
    );
    match outcome {
        Ok(()) => Ok(()),
        Err(TestError::Fail(reason, (_, transitions, _))) => {
            Err(format!("{reason}\nminimal sequence: {transitions:?}").into())
        }
        Err(error) => Err(error.to_string().into()),
    }
}

async fn run_case<S: RateLimitStore + AmountBudgetStore>(
    store: &S,
    quota: Quota,
    case: u64,
    mut model: Model,
    transitions: &[Transition],
    seen: Option<Arc<AtomicUsize>>,
) -> Result<(), TestCaseError> {
    for (step, transition) in transitions.iter().enumerate() {
        if let Some(seen) = &seen {
            seen.fetch_add(1, Ordering::SeqCst);
        }
        model = Buckets::apply(model, transition);
        let found = decide(store, quota, case, *transition)
            .await
            .map_err(fail)?;
        if found != model.expected {
            return Err(fail(format!(
                "step {step} {transition:?}: store answered {found:?}, model {:?}",
                model.expected
            )));
        }
    }
    Ok(())
}

async fn decide<S: RateLimitStore + AmountBudgetStore>(
    store: &S,
    quota: Quota,
    case: u64,
    transition: Transition,
) -> Result<Decision, Box<dyn Error>> {
    let now = SystemTime::now();
    let reset_at = now + DAY;
    Ok(match transition {
        Transition::Consume(key) => {
            let decision = store
                .check_and_consume(&format!("rl:model:{case}:bucket:{key}"), quota)
                .await?;
            (decision.allowed, decision.remaining)
        }
        Transition::ConsumeAmount(key, amount) => {
            let decision = store
                .check_and_consume_amount(
                    &format!("rl:model:{case}:amount:{key}"),
                    amount,
                    AMOUNT_LIMIT,
                    now,
                    reset_at,
                )
                .await?;
            (decision.allowed, decision.remaining)
        }
        Transition::Release(key, amount) => {
            let decision = store
                .release_amount(
                    &format!("rl:model:{case}:amount:{key}"),
                    amount,
                    AMOUNT_LIMIT,
                    now,
                    reset_at,
                )
                .await?;
            (decision.allowed, decision.remaining)
        }
    })
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}
