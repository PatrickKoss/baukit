//! The GrantRevoke trace test.
//!
//! Requests, their writes and jobs meet the changes of the user in a seeded random order, on the real
//! services and PostgreSQL. With `BAUKIT_TRACE_DIR` set, every seed writes
//! `GrantRevoke/<test>-<seed>.ndjson`, which `models/trace-check.sh` checks against
//! `GrantRevokeTrace.tla`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

use baukit_audit::Via;
use baukit_auth::{
    access::Caller,
    ask_first::AskFirstChange,
    client_grant::{
        ClientGrantChange, ClientGrantError, ClientGrantService, LimitChange,
        PostgresClientGrantStore, RecheckError, recheck_credential,
    },
};
use baukit_core::clock::Clock;
use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::credential_recheck::{
    NOTES_READ, NOTES_WRITE, TestError, assistant, client_id_of, fixture, insert_note, instant,
    note_count, owner,
};

const MODEL: &str = "GrantRevoke";
const USER_NODE: &str = "owner";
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

enum Request {
    Admitted(Caller),
    Queued(Via),
}

struct World {
    pool: PgPool,
    owner_id: Uuid,
    clock: MovedClock,
    grants: ClientGrantService<PostgresClientGrantStore, MovedClock>,
    current: Uuid,
    numbers: HashMap<Uuid, u32>,
    requests: Vec<(String, Request)>,
    named: usize,
    written: i64,
    refused_writes: usize,
    rng: DifferentialRng,
    sink: SelectedTraceSink,
}

impl World {
    async fn new(pool: PgPool, seed: u64, sink: SelectedTraceSink) -> Result<Self, TestError> {
        let owner_id = owner(&pool).await?;
        let clock = MovedClock(Arc::new(Mutex::new(instant())));
        let store = Arc::new(PostgresClientGrantStore::new(pool.clone()));
        let grants = ClientGrantService::new(store, &[NOTES_READ])?.with_clock(clock.clone());
        let current = client_id_of(&grants.caller(owner_id, &assistant()).await?);
        Ok(Self {
            pool,
            owner_id,
            clock,
            grants,
            current,
            numbers: HashMap::from([(current, 1)]),
            requests: Vec::new(),
            named: 0,
            written: 0,
            refused_writes: 0,
            rng: DifferentialRng::new(seed),
            sink,
        })
    }

    async fn check(&mut self) -> Result<(), TestError> {
        self.named += 1;
        let name = format!("r{}", self.named);
        let caller = match self.grants.caller(self.owner_id, &assistant()).await {
            Ok(caller) => Some(caller),
            Err(ClientGrantError::Revoked | ClientGrantError::Expired) => None,
            Err(error) => return Err(error.into()),
        };
        let used = caller.as_ref().map_or(self.current, client_id_of);
        let admitted = caller.filter(|caller| caller.may(NOTES_WRITE));
        let phase = if admitted.is_some() {
            "admitted"
        } else {
            "refused"
        };
        trace_event!(self.sink, model: MODEL, node: &name, event: "Check",
            args: { request: name.as_str() },
            state: { grant: self.numbers[&used], phase: phase });
        if let Some(caller) = admitted {
            self.requests.push((name, Request::Admitted(caller)));
        }
        Ok(())
    }

    async fn advance(&mut self) -> Result<(), TestError> {
        if self.requests.is_empty() {
            return self.check().await;
        }
        let picked = self.rng.below(u64::try_from(self.requests.len())?);
        let (name, request) = self.requests.swap_remove(usize::try_from(picked)?);
        let mut transaction = self.pool.begin().await?;
        insert_note(&mut transaction, self.owner_id).await?;
        let (event, rechecked, done, refused) = match &request {
            Request::Admitted(caller) => (
                "Commit",
                caller
                    .recheck(&mut transaction, self.owner_id, &[NOTES_WRITE], &self.clock)
                    .await,
                "queued",
                "refused",
            ),
            Request::Queued(via) => (
                "RunJob",
                recheck_credential(
                    &mut transaction,
                    self.owner_id,
                    *via,
                    &[NOTES_WRITE],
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
            Err(RecheckError::GrantRequired(_)) => {
                transaction.rollback().await?;
                self.refused_writes += 1;
                refused
            }
            Err(error) => return Err(error.into()),
        };
        trace_event!(self.sink, model: MODEL, node: &name, event: event,
            args: { request: name.as_str() }, state: { phase: phase });
        assert_eq!(note_count(&self.pool, self.owner_id).await?, self.written);
        if is_written && let Request::Admitted(caller) = request {
            let via = caller.via().ok_or("a client has a grant")?;
            self.requests.push((name, Request::Queued(via)));
        }
        Ok(())
    }

    async fn change(&mut self) -> Result<(), TestError> {
        let allowed = self.rng.below(3) != 0;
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
            resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
        };
        let changed = self
            .grants
            .change(self.owner_id, self.current, change)
            .await;
        if if_allowed(changed)?.is_some() {
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Change",
                args: { allowed: allowed }, state: {});
        }
        Ok(())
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
            trace_event!(self.sink, model: MODEL, node: USER_NODE, event: "Reconnect",
                args: {}, state: { grant: number });
        }
        Ok(())
    }

    async fn step(&mut self) -> Result<(), TestError> {
        match self.rng.below(16) {
            0..=4 => self.check().await?,
            5..=9 => self.advance().await?,
            10..=12 => self.change().await?,
            13 => self.revoke().await?,
            14 => self.expire().await?,
            _ => self.reconnect().await?,
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn grant_revoke_trace_matches_the_model() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let (mut written, mut refused) = (0, 0);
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
    }
    assert!(written > 0, "no seed wrote");
    assert!(refused > 0, "no seed had a change between check and write");
    Ok(())
}
