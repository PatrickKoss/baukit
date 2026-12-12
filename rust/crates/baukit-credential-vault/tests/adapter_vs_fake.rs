#![cfg(test)]
//! Holds `MemoryKeyRingStore` equal to `PostgresKeyRingStore`: generated command streams must give
//! the same results and leave the same keys and rows after every step.

use baukit_core::clock::Timestamp;
use baukit_credential_vault::{
    EncryptedCredentials,
    managed::{
        BoxError, DeleteOutcome, KeyChange, KeyChangeLog, KeyRingStep, KeyRingStore, KeyRotation,
        KeyState, ManagedKeyError, ManagedKeys, MemoryKeyRingStore, MemorySealedRows, PassTime,
        PostgresKeyRingStore, RotationSchedule, RowWriteError, SealedRows, StoredKey,
    },
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use sqlx::PgPool;

#[path = "support/postgres.rs"]
mod postgres;
#[path = "support/rows.rs"]
mod rows;
mod support;
use postgres::{PostgresRows, TestError, postgres};
use rows::{read, replaced_root, seal};
use support::{DAY, at, ring, root};

const ROWS: [&str; 3] = ["row-0", "row-1", "row-2"];
const WAITS: [i64; 5] = [60, 5 * 60, 60 * 60, DAY, 90 * DAY];

#[derive(Clone, Debug)]
enum Command {
    Advance(i64),
    Request,
    Pass,
    Refresh,
    ReplaceRoot,
    Store(usize),
    StoreStale(usize),
    Open(usize),
    /// One step of the port on its own, committed or dropped.
    Step {
        change: Change,
        version: i32,
        commit: bool,
    },
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Prepare,
    InsertActive,
    Activate,
    Delete,
}

fn generate(rng: &mut DifferentialRng) -> Command {
    match rng.below(20) {
        0..=3 => Command::Advance(WAITS[rng.index(WAITS.len())]),
        4..=5 => Command::Request,
        6..=10 => Command::Pass,
        11 => Command::Refresh,
        12 => Command::ReplaceRoot,
        13..=14 => Command::Store(rng.index(ROWS.len())),
        15 => Command::StoreStale(rng.index(ROWS.len())),
        16..=17 => Command::Open(rng.index(ROWS.len())),
        _ => Command::Step {
            change: [
                Change::Prepare,
                Change::InsertActive,
                Change::Activate,
                Change::Delete,
            ][rng.index(4)],
            version: i32::try_from(rng.below(8)).expect("small") + 1,
            commit: rng.chance(1, 2),
        },
    }
}

trait Rows: Clone {
    async fn write(&self, id: &str, row: EncryptedCredentials) -> Result<(), RowWriteError>;
    async fn load(&self, id: &str) -> Result<Option<EncryptedCredentials>, BoxError>;
}

impl Rows for MemorySealedRows {
    async fn write(&self, id: &str, row: EncryptedCredentials) -> Result<(), RowWriteError> {
        self.put(id, row).await
    }

    async fn load(&self, id: &str) -> Result<Option<EncryptedCredentials>, BoxError> {
        Ok(self.get(id))
    }
}

impl Rows for PostgresRows {
    async fn write(&self, id: &str, row: EncryptedCredentials) -> Result<(), RowWriteError> {
        self.put(id, row).await
    }

    async fn load(&self, id: &str) -> Result<Option<EncryptedCredentials>, BoxError> {
        self.get(id).await
    }
}

struct NoLog;

impl<S: KeyRingStep> KeyChangeLog<S> for NoLog {
    async fn record(&self, _step: &mut S, _change: &KeyChange) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

/// What both stores must agree on. Wrapped keys are random, so only their length is compared.
#[derive(Debug, PartialEq)]
struct Observed {
    result: String,
    requested: bool,
    root_key_since: Timestamp,
    keys: Vec<(i32, KeyState, usize, Timestamp)>,
    rows: Vec<Option<i32>>,
}

/// Applies commands to one store.
struct Driver<S, R> {
    store: S,
    rows: R,
    keys: ManagedKeys<S>,
    stale: EncryptedCredentials,
    now: i64,
    root: u8,
}

impl<S, R> Driver<S, R>
where
    S: KeyRingStore + Clone,
    R: Rows + SealedRows<S::Step>,
{
    async fn new(store: S, rows: R) -> Result<Self, ManagedKeyError> {
        let keys = ManagedKeys::new(store.clone(), ring(), root(0));
        let rotation = rotation(&keys, &rows);
        rotation.start(PassTime::At(at(0))).await?;
        let stale = seal(&*keys.active_keys().await?, b"stale");
        Ok(Self {
            store,
            rows,
            keys,
            stale,
            now: 0,
            root: 0,
        })
    }

    async fn step(
        &self,
        change: Change,
        version: i32,
        commit: bool,
    ) -> Result<String, ManagedKeyError> {
        let now = at(self.now);
        let mut step = self.store.begin(&ring(), PassTime::At(now)).await?;
        let insert = |state| StoredKey {
            version,
            state,
            wrapped: vec![0; 60],
            state_changed_at: now,
        };
        let shown = match change {
            Change::Prepare => format!("{:?}", step.insert_key(&insert(KeyState::Prepared)).await?),
            Change::InsertActive => {
                format!("{:?}", step.insert_key(&insert(KeyState::Active)).await?)
            }
            Change::Activate => format!("{:?}", step.activate(version, now).await?),
            Change::Delete => {
                let outcome = step.delete_key(version).await?;
                if outcome == DeleteOutcome::InUse {
                    return Ok("in use".to_owned());
                }
                format!("{outcome:?}")
            }
        };
        if commit {
            step.commit().await?;
        }
        Ok(shown)
    }

    async fn run(&mut self, command: &Command) -> Result<String, ManagedKeyError> {
        match command {
            Command::Advance(seconds) => {
                self.now += seconds;
                Ok(String::new())
            }
            Command::Request => Ok(format!("{:?}", self.keys.request_rotation().await?)),
            Command::Pass => self.pass().await,
            Command::Refresh => {
                let keys = self.keys.refresh().await?;
                Ok(format!(
                    "{} of {:?}",
                    keys.active_version(),
                    keys.versions().collect::<Vec<_>>()
                ))
            }
            Command::ReplaceRoot => {
                let (old, new) = (self.root, self.root.wrapping_add(1));
                let replaced = replaced_root(new, old);
                self.keys = ManagedKeys::new(self.store.clone(), ring(), replaced);
                self.root = new;
                self.pass().await
            }
            Command::Store(row) => {
                let (rows, id) = (&self.rows, ROWS[*row]);
                let value = id.as_bytes();
                self.keys
                    .store_row(async |keys| rows.write(id, seal(&keys, value)).await)
                    .await?;
                Ok("stored".to_owned())
            }
            Command::StoreStale(row) => {
                let written = self.rows.write(ROWS[*row], self.stale.clone()).await;
                Ok(match written {
                    Ok(()) => "stored".to_owned(),
                    Err(error) => error.to_string(),
                })
            }
            Command::Open(row) => {
                let (rows, id) = (&self.rows, ROWS[*row]);
                let value = read(&self.keys, async || rows.load(id).await).await?;
                Ok(format!("{value:?}"))
            }
            Command::Step {
                change,
                version,
                commit,
            } => self.step(*change, *version, *commit).await,
        }
    }

    async fn pass(&self) -> Result<String, ManagedKeyError> {
        let time = PassTime::At(at(self.now));
        let report = rotation(&self.keys, &self.rows).pass(time).await?;
        Ok(format!("{report:?}"))
    }

    async fn observe(&self, result: String) -> Result<Observed, ManagedKeyError> {
        let mut step = self
            .store
            .begin(&ring(), PassTime::At(at(self.now)))
            .await?;
        let state = step.ring().await?;
        drop(step);
        let mut rows = Vec::new();
        for id in ROWS {
            let row = self.rows.load(id).await.map_err(ManagedKeyError::Storage)?;
            rows.push(row.map(|row| row.key_version));
        }
        let keys = state.keys.into_iter();
        Ok(Observed {
            result,
            requested: state.rotation_requested,
            root_key_since: state.root_key_since,
            keys: keys
                .map(|key| {
                    (
                        key.version,
                        key.state,
                        key.wrapped.len(),
                        key.state_changed_at,
                    )
                })
                .collect(),
            rows,
        })
    }
}

fn rotation<S, R>(keys: &ManagedKeys<S>, rows: &R) -> KeyRotation<S, R, NoLog>
where
    S: KeyRingStore + Clone,
    R: SealedRows<S::Step> + Clone,
{
    KeyRotation::new(
        keys.clone(),
        rows.clone(),
        NoLog,
        RotationSchedule::default(),
    )
    .expect("the default schedule")
}

impl<S, R> DifferentialSubject<Command> for Driver<S, R>
where
    S: KeyRingStore + Clone,
    R: Rows + SealedRows<S::Step>,
{
    type Output = Result<Observed, String>;

    async fn apply(&mut self, command: &Command) -> Self::Output {
        let result = match self.run(command).await {
            Ok(result) => result,
            Err(error) => format!("error: {error}"),
        };
        self.observe(result)
            .await
            .map_err(|error| error.to_string())
    }
}

async fn memory() -> Result<Driver<MemoryKeyRingStore, MemorySealedRows>, String> {
    let store = MemoryKeyRingStore::new();
    let rows = store.rows(&ring());
    Driver::new(store, rows)
        .await
        .map_err(|error| error.to_string())
}

async fn emptied(pool: &PgPool) -> Result<Driver<PostgresKeyRingStore, PostgresRows>, String> {
    sqlx::query("TRUNCATE baukit_key_rings, baukit_data_keys, sealed_rows CASCADE")
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    let rows = PostgresRows {
        pool: pool.clone(),
        ring: ring(),
    };
    Driver::new(PostgresKeyRingStore::new(pool.clone()), rows)
        .await
        .map_err(|error| error.to_string())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_fixture, pool) = postgres().await?;
    assert_differential(
        DifferentialConfig::default(),
        generate,
        async || emptied(&pool).await,
        memory,
    )
    .await;
    Ok(())
}

#[tokio::test]
async fn generated_streams_reach_every_outcome() {
    let mut rng = DifferentialRng::new(1);
    let mut outcomes = String::new();
    for _ in 0..20 {
        let mut driver = memory().await.expect("driver");
        for _ in 0..200 {
            let observed = driver.apply(&generate(&mut rng)).await.expect("observed");
            outcomes.push_str(&observed.result);
        }
    }
    for outcome in [
        "kind: Prepared",
        "kind: Retired",
        "kind: Activated",
        "kind: Rewrapped",
        "kind: Deleted",
        "resealed: 1",
        "in use",
        "Deleted",
        "stored",
        "the data key of the row is gone",
        "error: no root key opens",
        "error: the data key store failed",
        "error: ring credentials has no version",
        "Some(",
        "None",
    ] {
        assert!(outcomes.contains(outcome), "no stream reached {outcome}");
    }
}
