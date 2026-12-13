//! KeyRotation simulation: two instances on one `MemoryKeyRingStore`, each with a rotation loop, a
//! writer and a reader. Every actor stops between any two statements and an instance crashes at any
//! of those points, so a writer pauses between choosing a key and storing its row. Each step that
//! the KeyRotation model names writes a trace line (`models/KeyRotation/README.md`).

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use baukit_config::{LiveSecret, Secret};
use baukit_core::clock::Clock;
use baukit_credential_vault::{
    CredentialSecrets,
    managed::{
        KeyRotation, KeyState, ManagedKeyError, ManagedKeys, MemoryEvent, MemoryEventKind,
        MemoryKeyChangeLog, MemoryKeyRingStore, MemorySealedRows, PassTime, RingName, RootKey,
        RotationRequest, RotationSchedule, RowWriteError,
    },
};
use baukit_sim::{
    SimConfig, SimContext, SimError, SimFailure, Simulation, Violation, ensure, run_env_seeds,
    run_seed,
};
use baukit_trace::TraceRecord;
use uuid::Uuid;

const MODEL: &str = "KeyRotation";
const INSTANCES: [&str; 2] = ["i1", "i2"];
const ROWS: [&str; 2] = ["r1", "r2"];
const ROLES: usize = 3;
const OPERATOR: usize = INSTANCES.len() * ROLES;
const DEFAULT_SEEDS: u64 = 200;
const REFRESH_PERCENT: u64 = 20;
const REQUEST_PERCENT: u64 = 15;
const POLLS_PER_READ: usize = 32;
const ROOT_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

type Operation = Pin<Box<dyn Future<Output = Result<(), ManagedKeyError>>>>;
type Rotation = KeyRotation<MemoryKeyRingStore, MemorySealedRows, MemoryKeyChangeLog>;

/// One process. A crash drops its three operations at whatever statement they stopped.
struct Instance {
    keys: ManagedKeys<MemoryKeyRingStore>,
    rotation: Arc<Rotation>,
    rows: MemorySealedRows,
    running: [Option<Operation>; ROLES],
}

struct KeyRotationSim {
    store: MemoryKeyRingStore,
    instances: Vec<Instance>,
}

fn violation(error: &ManagedKeyError) -> Violation {
    Violation::new(error.to_string())
}

fn ring() -> Result<RingName, Violation> {
    RingName::new("sim").map_err(|error| violation(&error))
}

impl Instance {
    fn boot(store: &MemoryKeyRingStore, name: &str) -> Result<Self, Violation> {
        let ring = ring()?;
        let store = store.for_instance(name);
        let root = RootKey::new(LiveSecret::fixed(Secret::new(ROOT_KEY.to_owned())));
        let rows = store.rows(&ring);
        let keys = ManagedKeys::new(store, ring, root);
        let schedule = RotationSchedule {
            rotate_after: Some(3 * DAY),
            ..RotationSchedule::default()
        };
        let rotation = KeyRotation::new(keys.clone(), rows.clone(), MemoryKeyChangeLog, schedule)
            .map_err(|error| violation(&error))?;
        Ok(Self {
            keys,
            rotation: Arc::new(rotation),
            rows,
            running: [None, None, None],
        })
    }

    fn loop_step(&self, context: &mut SimContext) -> Operation {
        if context.chance(REFRESH_PERCENT) {
            let keys = self.keys.clone();
            return Box::pin(async move { keys.refresh().await.map(drop) });
        }
        let rotation = Arc::clone(&self.rotation);
        let time = PassTime::At(context.clock().now());
        Box::pin(async move {
            let report = rotation.pass(time).await?;
            assert_eq!(
                report.unopenable_rows, 0,
                "a reseal met a row it cannot open"
            );
            Ok(())
        })
    }

    fn write(&self, row: &'static str) -> Operation {
        let (keys, rows) = (self.keys.clone(), self.rows.clone());
        Box::pin(async move {
            keys.store_row(async |keys| {
                let secrets = CredentialSecrets::new()
                    .with("token", row.as_bytes().to_vec())
                    .map_err(|error| RowWriteError::Other(Box::new(error)))?;
                let sealed = keys
                    .cipher()
                    .encrypt(Uuid::nil(), &secrets)
                    .map_err(|error| RowWriteError::Other(Box::new(error)))?;
                rows.put(row, sealed).await
            })
            .await
        })
    }

    fn read(&self, row: &'static str) -> Operation {
        let (keys, rows) = (self.keys.clone(), self.rows.clone());
        Box::pin(async move {
            let found = keys
                .open_row(async || Ok(rows.get(row)), |row| row.key_version)
                .await?;
            if let Some((sealed, keys)) = found {
                let secrets = keys.cipher().decrypt(&sealed)?;
                assert_eq!(secrets.get("token"), Some(row.as_bytes()));
            }
            Ok(())
        })
    }

    /// Starts the role's next operation, or takes the running one to its next statement. A read
    /// that has begun runs to its end, so that its second look at the row follows the first.
    fn step(&mut self, role: usize, context: &mut SimContext) -> Result<(), Violation> {
        let row = ROWS.get(context.index(ROWS.len())).copied().unwrap_or("r1");
        let next = match role {
            0 => self.loop_step(context),
            1 => self.write(row),
            _ => self.read(row),
        };
        let Some(slot) = self.running.get_mut(role) else {
            return Ok(());
        };
        let polls = if role == 2 && slot.is_some() {
            POLLS_PER_READ
        } else {
            1
        };
        let running = slot.get_or_insert(next);
        for _ in 0..polls {
            let mut task = Context::from_waker(Waker::noop());
            if let Poll::Ready(result) = running.as_mut().poll(&mut task) {
                *slot = None;
                return result.map(drop).map_err(|error| violation(&error));
            }
        }
        Ok(())
    }
}

impl KeyRotationSim {
    fn new(store: MemoryKeyRingStore) -> Self {
        Self {
            store,
            instances: Vec::new(),
        }
    }

    fn record_events(&self, context: &mut SimContext) -> Result<(), Violation> {
        for event in self.store.take_events() {
            context.record(&record(event))?;
        }
        Ok(())
    }
}

fn record(event: MemoryEvent) -> TraceRecord {
    let MemoryEvent {
        instance,
        kind,
        active,
        newest,
        requested,
    } = event;
    let line = |name: &str| TraceRecord::new(MODEL, &instance, name);
    let record = match kind {
        MemoryEventKind::Refresh => line("Refresh"),
        MemoryEventKind::RequestRotation => line("RequestRotation"),
        MemoryEventKind::CommitPrepare(key) => line("CommitPrepare").arg("key", key),
        MemoryEventKind::CommitActivate(key) => line("CommitActivate").arg("key", key),
        MemoryEventKind::CommitReseal(row) => line("CommitReseal").arg("row", row),
        MemoryEventKind::CommitDelete { version, deleted } => line("CommitDelete")
            .arg("key", version)
            .arg("deleted", deleted),
        MemoryEventKind::StoreRow {
            row,
            version,
            stored,
        } => line("StoreRow")
            .arg("row", row)
            .arg("key", version)
            .arg("stored", stored),
    };
    record
        .state("active", active)
        .state("newest", newest)
        .state("requested", requested)
}

impl Simulation for KeyRotationSim {
    fn actors(&self) -> usize {
        OPERATOR + 1
    }

    async fn setup(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let time = PassTime::At(context.clock().now());
        for name in INSTANCES {
            let instance = Instance::boot(&self.store, name)?;
            instance
                .rotation
                .start(time)
                .await
                .map_err(|error| violation(&error))?;
            self.instances.push(instance);
        }
        self.record_events(context)
    }

    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        tokio::task::yield_now().await;
        if actor == OPERATOR {
            if context.chance(REQUEST_PERCENT)
                && let Some(instance) = self.instances.first()
            {
                let request = Box::pin(instance.keys.request_rotation());
                poll_request(request)?;
            }
        } else if let Some(instance) = self.instances.get_mut(actor / ROLES) {
            instance.step(actor % ROLES, context)?;
        }
        self.record_events(context)
    }

    async fn crash(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        let index = actor / ROLES;
        let (Some(instance), Some(name)) = (self.instances.get_mut(index), INSTANCES.get(index))
        else {
            return Ok(());
        };
        *instance = Instance::boot(&self.store, name)?;
        context.record(&TraceRecord::new(MODEL, *name, "Crash"))?;
        instance
            .keys
            .refresh()
            .await
            .map_err(|error| violation(&error))?;
        self.record_events(context)
    }

    async fn check(&mut self, _: &SimContext) -> Result<(), Violation> {
        let ring = ring()?;
        let keys = self.store.keys(&ring);
        let active = keys.iter().filter(|key| key.state == KeyState::Active);
        ensure(active.count() == 1, || format!("active keys: {keys:?}"))?;
        for (row, version) in self.store.rows(&ring).versions() {
            ensure(keys.iter().any(|key| key.version == version), || {
                format!("{row} is sealed with version {version}, which is gone")
            })?;
        }
        Ok(())
    }
}

/// A request waits while a loop holds the ring. The operator gives up then and asks again later.
fn poll_request(
    mut request: Pin<Box<impl Future<Output = Result<RotationRequest, ManagedKeyError>>>>,
) -> Result<(), Violation> {
    const POLLS: usize = 3;
    for _ in 0..POLLS {
        let mut task = Context::from_waker(Waker::noop());
        if let Poll::Ready(result) = request.as_mut().poll(&mut task) {
            return result.map(drop).map_err(|error| violation(&error));
        }
    }
    Ok(())
}

fn memory_sim(_: &SimContext) -> KeyRotationSim {
    KeyRotationSim::new(MemoryKeyRingStore::new())
}

fn without_foreign_key(_: &SimContext) -> KeyRotationSim {
    KeyRotationSim::new(MemoryKeyRingStore::without_foreign_key())
}

fn config() -> SimConfig {
    SimConfig {
        steps: 600,
        crash_percent: 3,
        jump_percent: 12,
        max_tick: Duration::from_secs(10 * 60),
        long_jump: DAY / 2,
        ..SimConfig::new("key_rotation")
    }
}

fn quiet() -> SimConfig {
    SimConfig {
        trace_dir: None,
        ..config()
    }
}

#[test]
fn key_rotation_holds_on_every_seed() -> Result<(), SimError> {
    let passed = run_env_seeds(&config(), DEFAULT_SEEDS, memory_sim)?;
    assert!(passed >= 1);
    Ok(())
}

#[test]
fn one_seed_gives_the_same_trace_bytes_twice() -> Result<(), SimFailure> {
    let first = run_seed(&quiet(), 17, memory_sim)?.to_ndjson();
    assert_eq!(first, run_seed(&quiet(), 17, memory_sim)?.to_ndjson());
    assert_ne!(first, run_seed(&quiet(), 18, memory_sim)?.to_ndjson());
    Ok(())
}

#[test]
fn the_seeds_reach_every_step_a_refused_write_and_a_refused_delete() -> Result<(), SimFailure> {
    let mut traces = String::new();
    for seed in 1..=DEFAULT_SEEDS {
        traces.push_str(&run_seed(&quiet(), seed, memory_sim)?.to_ndjson());
    }
    for reached in [
        "\"event\":\"Crash\"",
        "\"event\":\"Refresh\"",
        "\"event\":\"RequestRotation\"",
        "\"event\":\"CommitPrepare\"",
        "\"event\":\"CommitActivate\"",
        "\"event\":\"CommitReseal\"",
        "\"deleted\":true",
        "\"deleted\":false",
        "\"stored\":true",
        "\"stored\":false",
    ] {
        assert!(traces.contains(reached), "no seed reached {reached}");
    }
    Ok(())
}

#[test]
fn a_table_without_the_foreign_key_loses_a_row_and_its_seed_replays_it() {
    let failure = (1..=DEFAULT_SEEDS)
        .find_map(|seed| run_seed(&quiet(), seed, without_foreign_key).err())
        .expect("a seed that loses a row");
    let message = failure.to_string();
    assert!(message.contains("which is gone"), "{message}");
    let replay = run_seed(&quiet(), failure.seed, without_foreign_key).err();
    assert_eq!(replay, Some(failure));
}

#[test]
fn the_golden_seeds_match_the_traces_the_model_accepts() -> Result<(), SimFailure> {
    for (seed, golden) in [
        (
            7,
            include_str!("../../../../models/KeyRotation/traces/sim_seed7.ndjson"),
        ),
        (
            150,
            include_str!("../../../../models/KeyRotation/traces/sim_seed150.ndjson"),
        ),
    ] {
        assert_eq!(run_seed(&quiet(), seed, memory_sim)?.to_ndjson(), golden);
    }
    Ok(())
}
