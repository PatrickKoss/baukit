//! The GrantRevoke trace test.
//!
//! Requests, their writes and jobs meet the changes of the user in a seeded random order, on the real
//! services and PostgreSQL. With `BAUKIT_TRACE_DIR` set, every seed writes
//! `GrantRevoke/<test>-<seed>.ndjson`, which `models/trace-check.sh` checks against
//! `GrantRevokeTrace.tla`.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Instant,
};

use baukit_audit::Via;
use baukit_auth::{
    access::{Caller, Permission, Touches},
    ask_first::AskFirstChange,
    chosen_objects::{CheckedObjects, ResourcesChange},
    client_grant::{
        ClientGrantChange, ClientGrantError, ClientGrantService, LimitChange,
        PostgresClientGrantStore, RecheckError, recheck_credential_objects,
    },
};
use baukit_core::clock::Clock;
use baukit_test::{DifferentialRng, InMemorySelectableObjects};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::credential_recheck::{
    TestError, assistant, client_id_of, fixture, insert_note, instant, note_count, owner,
};

const MODEL: &str = "GrantRevoke";
const USER_NODE: &str = "owner";
const NOTEBOOK: &str = "notebook";
const NOTES_READ: Permission = Permission::new("notes:read").within(NOTEBOOK);
const NOTES_WRITE: Permission = Permission::new("notes:write").within(NOTEBOOK);
/// The names of the notebooks in the log. A set of them is a bit mask.
const OBJECTS: [&str; 2] = ["o1", "o2"];
const EVERY: usize = 3;
const SEEDS: u64 = 24;
const STEPS: usize = 60;

#[derive(Clone)]
struct MovedClock(Arc<Mutex<Timestamp>>);

impl MovedClock {
    fn move_to(&self, now: Timestamp) {
        *self.0.lock().expect("clock") = now;
    }
}

impl Clock for MovedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("clock")
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

/// Returns `None` for a change that the current state of the grant does not allow.
fn if_allowed<T>(outcome: Result<T, ClientGrantError>) -> Result<Option<T>, ClientGrantError> {
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(ClientGrantError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

enum Stage {
    Admitted(Caller),
    Queued(Via),
}

struct Request {
    name: String,
    /// The notebooks that it writes to.
    touches: usize,
    stage: Stage,
}

fn named(objects: usize) -> Vec<&'static str> {
    picked(OBJECTS, objects)
}

fn picked<T>(all: [T; 2], objects: usize) -> Vec<T> {
    all.into_iter()
        .enumerate()
        .filter(|(index, _)| objects >> index & 1 == 1)
        .map(|(_, object)| object)
        .collect()
}

fn may_write(caller: &Caller, notebooks: &[Uuid]) -> bool {
    let selection = caller.selection(NOTES_WRITE);
    caller.may(NOTES_WRITE)
        && caller.selection_unsupported(&[NOTES_WRITE], true).is_none()
        && notebooks.iter().all(|notebook| selection.allows(*notebook))
}

struct World {
    pool: PgPool,
    owner_id: Uuid,
    clock: MovedClock,
    grants: ClientGrantService<PostgresClientGrantStore, MovedClock>,
    current: Uuid,
    numbers: HashMap<Uuid, u32>,
    notebooks: [Uuid; 2],
    objects: InMemorySelectableObjects,
    allowed: bool,
    chosen: usize,
    requests: Vec<Request>,
    named: usize,
    written: i64,
    refused_writes: usize,
    outside_writes: usize,
    rng: DifferentialRng,
    sink: SelectedTraceSink,
}

impl World {
    async fn new(pool: PgPool, seed: u64, sink: SelectedTraceSink) -> Result<Self, TestError> {
        let owner_id = owner(&pool).await?;
        let clock = MovedClock(Arc::new(Mutex::new(instant())));
        let store = Arc::new(PostgresClientGrantStore::new(pool.clone()));
        let grants = ClientGrantService::new(store, &[NOTES_READ])?
            .with_chosen_objects(&[NOTES_READ, NOTES_WRITE])
            .with_clock(clock.clone());
        let objects = InMemorySelectableObjects::new();
        let notebooks = OBJECTS.map(|name| objects.insert(owner_id, NOTEBOOK, name));
        let current = client_id_of(&grants.caller(owner_id, &assistant()).await?);
        Ok(Self {
            pool,
            owner_id,
            clock,
            grants,
            current,
            numbers: HashMap::from([(current, 1)]),
            notebooks,
            objects,
            allowed: false,
            chosen: EVERY,
            requests: Vec::new(),
            named: 0,
            written: 0,
            refused_writes: 0,
            outside_writes: 0,
            rng: DifferentialRng::new(seed),
            sink,
        })
    }

    async fn check(&mut self) -> Result<(), TestError> {
        self.named += 1;
        let name = format!("r{}", self.named);
        let touches = self.some_objects()?;
        let caller = match self.grants.caller(self.owner_id, &assistant()).await {
            Ok(caller) => Some(caller),
            Err(ClientGrantError::Revoked | ClientGrantError::Expired) => None,
            Err(error) => return Err(error.into()),
        };
        let used = caller.as_ref().map_or(self.current, client_id_of);
        let admitted = caller.filter(|caller| may_write(caller, &picked(self.notebooks, touches)));
        let phase = if admitted.is_some() {
            "admitted"
        } else {
            "refused"
        };
        trace_event!(self.sink, model: MODEL, node: &name, event: "Check",
            args: { request: name.as_str(), objects: named(touches) },
            state: { grant: self.numbers[&used], phase: phase });
        if let Some(caller) = admitted {
            self.requests.push(Request {
                name,
                touches,
                stage: Stage::Admitted(caller),
            });
        }
        Ok(())
    }

    async fn advance(&mut self) -> Result<(), TestError> {
        if self.requests.is_empty() {
            return self.check().await;
        }
        let index = self.rng.below(u64::try_from(self.requests.len())?);
        let Request {
            name,
            touches,
            stage,
        } = self.requests.swap_remove(usize::try_from(index)?);
        let notebooks = picked(self.notebooks, touches);
        let touched = [Touches::new(NOTES_WRITE, &notebooks)];
        let mut transaction = self.pool.begin().await?;
        insert_note(&mut transaction, self.owner_id).await?;
        let (event, rechecked, done, refused) = match &stage {
            Stage::Admitted(caller) => (
                "Commit",
                caller
                    .recheck_objects(&mut transaction, self.owner_id, &touched, &self.clock)
                    .await,
                "queued",
                "refused",
            ),
            Stage::Queued(via) => (
                "RunJob",
                recheck_credential_objects(
                    &mut transaction,
                    self.owner_id,
                    *via,
                    &touched,
                    &self.clock,
                )
                .await,
                "done",
                "cancelled",
            ),
        };
        let is_written = rechecked.is_ok();
        let phase = match rechecked {
            Ok(()) => {
                transaction.commit().await?;
                self.written += 1;
                done
            }
            Err(error @ (RecheckError::GrantRequired(_) | RecheckError::OutsideSelection)) => {
                transaction.rollback().await?;
                self.refused_writes += 1;
                if matches!(error, RecheckError::OutsideSelection) {
                    self.outside_writes += 1;
                }
                refused
            }
            Err(error) => return Err(error.into()),
        };
        trace_event!(self.sink, model: MODEL, node: &name, event: event,
            args: { request: name.as_str() }, state: { phase: phase });
        assert_eq!(note_count(&self.pool, self.owner_id).await?, self.written);
        if is_written && let Stage::Admitted(caller) = stage {
            let via = caller.via().ok_or("a client has a grant")?;
            self.requests.push(Request {
                name,
                touches,
                stage: Stage::Queued(via),
            });
        }
        Ok(())
    }

    async fn change(&mut self) -> Result<(), TestError> {
        let allowed = self.rng.below(3) != 0;
        if self.store(allowed, ResourcesChange::keep()).await? {
            self.allowed = allowed;
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Change",
                args: { allowed: allowed }, state: {});
        }
        Ok(())
    }

    fn some_objects(&mut self) -> Result<usize, TestError> {
        Ok(usize::try_from(self.rng.below(3))? + 1)
    }

    /// Makes the selection smaller or larger. All notebooks are chosen by name or by no selection.
    async fn select(&mut self) -> Result<(), TestError> {
        let wanted = self.some_objects()?;
        let event = match wanted {
            wanted if wanted == self.chosen => return Ok(()),
            wanted if wanted & self.chosen == wanted => "Narrow",
            wanted if wanted & self.chosen == self.chosen => "Widen",
            _ => return Ok(()),
        };
        let resources = if wanted == EVERY && self.rng.below(2) == 0 {
            ResourcesChange::every()
        } else {
            let ids = picked(self.notebooks, wanted);
            let ids = BTreeMap::from([(NOTEBOOK.to_owned(), ids)]);
            let checked = CheckedObjects::check(&self.objects, self.owner_id, ids).await?;
            ResourcesChange::set(checked)
        };
        if self.store(self.allowed, resources).await? {
            self.chosen = wanted;
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: event,
                args: { objects: named(wanted) }, state: {});
        }
        Ok(())
    }

    async fn store(&self, allowed: bool, resources: ResourcesChange) -> Result<bool, TestError> {
        let mut permissions = vec![NOTES_READ];
        if allowed {
            permissions.push(NOTES_WRITE);
        }
        let change = ClientGrantChange {
            label: None,
            permissions: permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
            expires_at: self.clock.now() + SignedDuration::from_hours(1),
            ask_first: AskFirstChange::keep(),
            write_limit_per_day: LimitChange::Keep,
            spend_limit_per_day: LimitChange::Keep,
            resources,
        };
        let changed = self
            .grants
            .change(self.owner_id, self.current, change)
            .await;
        Ok(if_allowed(changed)?.is_some())
    }

    async fn revoke(&self) -> Result<(), TestError> {
        let revoked = self.grants.revoke(self.owner_id, self.current).await;
        if if_allowed(revoked)?.is_some() {
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Revoke",
                args: {}, state: {});
        }
        Ok(())
    }

    async fn expire(&self) -> Result<(), TestError> {
        let listed = self.grants.list_for_owner(self.owner_id).await?;
        let grant = listed.first().ok_or("the client has a grant")?;
        if grant.is_active_at(self.clock.now()) {
            self.clock.move_to(grant.expires_at);
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Expire",
                args: {}, state: {});
        }
        Ok(())
    }

    async fn reconnect(&mut self) -> Result<(), TestError> {
        let reconnected = self.grants.reconnect(self.owner_id, self.current).await;
        if let Some(grant) = if_allowed(reconnected)? {
            let number = self.numbers[&self.current] + 1;
            self.numbers.insert(grant.id, number);
            self.current = grant.id;
            self.allowed = false;
            self.chosen = EVERY;
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Reconnect",
                args: {}, state: { grant: number });
        }
        Ok(())
    }

    async fn step(&mut self) -> Result<(), TestError> {
        match self.rng.below(19) {
            0..=4 => self.check().await?,
            5..=9 => self.advance().await?,
            10..=12 => self.change().await?,
            13 => self.revoke().await?,
            14 => self.expire().await?,
            15..=17 => self.select().await?,
            _ => self.reconnect().await?,
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn grant_revoke_trace_matches_the_model() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let (mut written, mut refused, mut outside) = (0, 0, 0);
    for seed in 0..SEEDS {
        let run = TraceRun::new("grant_revoke_trace_matches_the_model", seed)?;
        let sink = SelectedTraceSink::from_env(run);
        let mut world = World::new(pool.clone(), seed, sink).await?;
        for _ in 0..STEPS {
            world.step().await?;
        }
        world.sink.finish().await?;
        written += world.written;
        refused += world.refused_writes;
        outside += world.outside_writes;
    }
    assert!(written > 0, "no seed wrote");
    assert!(refused > 0, "no seed had a change between check and write");
    assert!(
        outside > 0,
        "no seed had a narrowing between check and write"
    );
    Ok(())
}
