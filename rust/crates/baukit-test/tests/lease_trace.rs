#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! Three workers share one row of each lease table in `lease_stores`. A seeded schedule
//! claims, extends, releases, finishes and lets deadlines pass, also with leases a worker has lost.
//! Each seed writes `Lease/<test>-<seed>.ndjson` under `BAUKIT_TRACE_DIR`, which
//! `models/trace-check.sh` checks against `LeaseTrace.tla`.

use std::{error::Error, sync::atomic::Ordering};

use baukit_test::protocol::{LeaseStore, LeaseWrite};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink, trace_event};
use sqlx::PgPool;

mod lease_stores;

use lease_stores::{AttemptStore, SingleRowStore, TokenStore, TokenWrites, create_tables};

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "Lease";
const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
const SEEDS: u64 = 16;
const STEPS: usize = 40;
const STEPS_AFTER_FINISH: usize = 6;

/// The row after a call, read past the store.
struct RowState {
    live: bool,
    finished: bool,
}

trait ReadRow {
    async fn row(&self) -> Result<RowState, sqlx::Error>;
}

impl ReadRow for TokenStore {
    async fn row(&self) -> Result<RowState, sqlx::Error> {
        let (live, finished) = sqlx::query_as(
            "SELECT COALESCE(locked_until > now(), false), finished_at IS NOT NULL \
             FROM report_exports WHERE id = $1",
        )
        .bind(self.id)
        .fetch_one(&self.pool)
        .await?;
        Ok(RowState { live, finished })
    }
}

impl ReadRow for AttemptStore {
    async fn row(&self) -> Result<RowState, sqlx::Error> {
        let due: Option<i64> =
            sqlx::query_scalar("SELECT next_attempt_at FROM outgoing_messages WHERE id = $1")
                .bind(self.id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(RowState {
            live: due.is_some_and(|due| due > self.now.load(Ordering::SeqCst)),
            finished: due.is_none(),
        })
    }
}

impl ReadRow for SingleRowStore {
    async fn row(&self) -> Result<RowState, sqlx::Error> {
        let live: Option<bool> =
            sqlx::query_scalar("SELECT locked_until > now() FROM sweep_leases WHERE name = $1")
                .bind(Self::NAME)
                .fetch_optional(&self.pool)
                .await?;
        Ok(RowState {
            live: live.unwrap_or(false),
            finished: false,
        })
    }
}

/// How often a run saw the two answers that matter.
#[derive(Default)]
struct Seen {
    takeovers: u32,
    refused_writes: u32,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn lease_traces_match_the_model() -> Result<(), TestError> {
    let postgres = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    create_tables(&pool).await?;
    let (mut by_token, mut by_attempt, mut single_row) =
        (Seen::default(), Seen::default(), Seen::default());
    for seed in 1..=SEEDS {
        let store = TokenStore::new(pool.clone(), TokenWrites::CHECKED);
        run("lease_token", seed, &store, &mut by_token).await?;
        let store = AttemptStore::new(pool.clone());
        run("lease_attempt", seed, &store, &mut by_attempt).await?;
        let store = SingleRowStore::new(pool.clone());
        run("lease_single_row", seed, &store, &mut single_row).await?;
    }
    for seen in [by_token, by_attempt, single_row] {
        assert!(seen.takeovers > 0, "no seed took a row over");
        assert!(seen.refused_writes > 0, "no seed wrote with a lost lease");
    }
    Ok(())
}

async fn run<S>(test: &str, seed: u64, store: &S, seen: &mut Seen) -> Result<(), TestError>
where
    S: LeaseStore<Error = sqlx::Error> + ReadRow,
{
    let sink = SelectedTraceSink::from_env(TraceRun::new(test, seed)?);
    let mut draws = Draws(seed);
    let mut leases: [Option<S::Lease>; WORKERS.len()] = [const { None }; WORKERS.len()];
    let mut expired = false;
    let mut steps_left = STEPS;
    store.reset().await?;
    while steps_left > 0 {
        steps_left -= 1;
        let slot = draws.below(WORKERS.len());
        let name = WORKERS[slot];
        let draw = draws.below(12);
        if draw < 3 && store.row().await?.live {
            store.expire().await?;
            expired = true;
            trace_event!(sink, model: MODEL, node: "clock", event: "Expire", args: {},
                state: { live: store.row().await?.live });
            continue;
        }
        let Some(lease) = leases[slot].as_ref().filter(|_| draw > 4) else {
            let claimed = store.claim().await?;
            trace_event!(sink, model: MODEL, node: name, event: "Claim",
                args: { worker: name },
                state: { won: claimed.is_some(), live: store.row().await?.live });
            if claimed.is_some() {
                seen.takeovers += u32::from(expired);
                expired = false;
                leases[slot] = claimed;
            }
            continue;
        };
        let (event, write) = match draw {
            5..=7 => ("Extend", store.extend(lease).await?),
            8..=10 => ("Release", store.release(lease).await?),
            _ => ("Finish", store.finish(lease).await?),
        };
        let accepted = match write {
            LeaseWrite::Applied => true,
            LeaseWrite::Refused => false,
            LeaseWrite::NotOffered => continue,
        };
        let RowState { live, finished } = store.row().await?;
        trace_event!(sink, model: MODEL, node: name, event: event,
            args: { worker: name, accepted: accepted },
            state: { live: live, finished: finished });
        seen.refused_writes += u32::from(!accepted);
        if finished {
            steps_left = steps_left.min(STEPS_AFTER_FINISH);
        }
    }
    sink.finish().await?;
    Ok(())
}

/// Deterministic pseudo-random draws (`SplitMix64`).
struct Draws(u64);

impl Draws {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^= mixed >> 31;
        let bound = u64::try_from(bound).expect("the bound fits u64");
        usize::try_from(mixed % bound).expect("a value below the bound fits usize")
    }
}
