//! Holds `InMemoryPendingActionStore` equal to `PostgresPendingActionStore` on generated command streams.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use baukit_auth::{
    ApiTokenError,
    access::Caller,
    client_grant::ClientGrantError,
    pending_action::{
        ActionRun, ActionRunner, PendingAction, PendingActionError, PendingActionState,
        PendingActionStore, PendingActionStoreError, PostgresPendingActionStore,
    },
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, InMemoryPendingActionStore,
    assert_differential,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::{
    credential_recheck::{fixture, instant, owner},
    pending_notes::{MovedClock, Product, TestError, note_of, prepare, question, session},
};

const OWNERS: u64 = 2;
const CREDENTIALS: u64 = 2;
const NOTES: u64 = 3;
const STREAMS: u64 = 48;

#[derive(Clone, Copy, Debug)]
enum Command {
    Ask {
        owner: usize,
        credential: usize,
        note: u64,
        version: i64,
    },
    Approve {
        owner: usize,
        action: usize,
    },
    Reject {
        owner: usize,
        action: usize,
    },
    List {
        owner: usize,
    },
    End {
        owner: usize,
        credential: usize,
    },
    Wait {
        hours: i64,
    },
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let mut below = |limit| usize::try_from(rng.below(limit)).unwrap_or(0);
    let (owner, credential, action) = (below(OWNERS), below(CREDENTIALS), below(8));
    match rng.below(16) {
        0..=5 => Command::Ask {
            owner,
            credential,
            note: rng.below(NOTES),
            version: if rng.below(4) == 0 { 2 } else { 1 },
        },
        6..=8 => Command::Approve { owner, action },
        9 | 10 => Command::Reject { owner, action },
        11 | 12 => Command::List { owner },
        13 if rng.below(3) == 0 => Command::End { owner, credential },
        _ => Command::Wait {
            hours: if rng.below(2) == 0 { 8 } else { 1 },
        },
    }
}

/// What a caller observes. An action has a random id, so its number stands for it.
#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Action(usize, PendingActionState, Option<u128>, Timestamp),
    Listed(Vec<(usize, PendingActionState)>),
    Decided(PendingActionState),
    NotFound,
    Waited,
    Failed(String),
}

/// The second note is always outdated, so its approval answers that the note changed.
const OUTDATED_NOTE: u128 = 1;

struct Driver<S, E> {
    store: Arc<S>,
    owners: Vec<(Uuid, Vec<Caller>)>,
    clock: MovedClock,
    end: E,
    numbers: HashMap<Uuid, usize>,
    ids: Vec<Uuid>,
}

impl<S, E> Driver<S, E> {
    fn observe(&mut self, answer: Result<PendingAction, PendingActionError>) -> Observed {
        match answer {
            Ok(action) => {
                let number = *self.numbers.entry(action.id).or_insert_with(|| {
                    self.ids.push(action.id);
                    self.ids.len() - 1
                });
                let note = note_of(&action).map(|(id, _)| id.as_u128());
                Observed::Action(number, action.state, note, action.expires_at)
            }
            Err(PendingActionError::Decided(state)) => Observed::Decided(state),
            Err(PendingActionError::NotFound) => Observed::NotFound,
            Err(error) => Observed::Failed(error.to_string()),
        }
    }

    fn action(&self, slot: usize) -> Uuid {
        let newest = self.ids.len().checked_sub(slot + 1);
        newest.map_or_else(Uuid::nil, |index| self.ids[index])
    }
}

impl<S, E> DifferentialSubject<Command> for Driver<S, E>
where
    S: PendingActionStore,
    E: AsyncFn(Uuid, &Caller) -> Result<(), String>,
{
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        match *command {
            Command::Ask {
                owner,
                credential,
                note,
                version,
            } => {
                let (owner_id, callers) = &self.owners[owner];
                let note = Uuid::from_u128(note.into());
                let question = question(*owner_id, &callers[credential], note, version);
                let answer = self.store.ask(question.expect("question")).await;
                self.observe(answer)
            }
            Command::Approve { owner, action } => {
                let (owner_id, action_id) = (self.owners[owner].0, self.action(action));
                let answer = self.store.approve(&session(), owner_id, action_id).await;
                self.observe(answer)
            }
            Command::Reject { owner, action } => {
                let (owner_id, action_id) = (self.owners[owner].0, self.action(action));
                let answer = self.store.reject(&session(), owner_id, action_id).await;
                self.observe(answer)
            }
            Command::List { owner } => {
                match self
                    .store
                    .list_for_owner(&session(), self.owners[owner].0)
                    .await
                {
                    Ok(listed) => {
                        let seen =
                            |action: &PendingAction| (self.numbers[&action.id], action.state);
                        Observed::Listed(listed.iter().map(seen).collect())
                    }
                    Err(error) => Observed::Failed(error.to_string()),
                }
            }
            Command::End { owner, credential } => {
                let (owner_id, callers) = &self.owners[owner];
                match (self.end)(*owner_id, &callers[credential]).await {
                    Ok(()) => Observed::Waited,
                    Err(error) => Observed::Failed(error),
                }
            }
            Command::Wait { hours } => {
                self.clock.advance(SignedDuration::from_hours(hours));
                Observed::Waited
            }
        }
    }
}

/// Runs an action without a table, so a note can be deleted again.
#[derive(Clone, Copy)]
struct AnswerOnly;

fn is_outdated(action: &PendingAction) -> bool {
    note_of(action).is_some_and(|(id, _)| id.as_u128() == OUTDATED_NOTE)
}

impl ActionRunner for AnswerOnly {
    type Done = ();

    async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
        pool.begin().await.map_err(PendingActionStoreError::new)
    }

    async fn run_in(
        &self,
        _transaction: &mut Transaction<'_, Postgres>,
        _caller: &Caller,
        action: &PendingAction,
    ) -> Result<ActionRun<()>, PendingActionStoreError> {
        Ok(if is_outdated(action) {
            ActionRun::Outdated
        } else {
            ActionRun::Done(())
        })
    }

    async fn record_in(
        &self,
        _connection: &mut PgConnection,
        _caller: &Caller,
        _action: &PendingAction,
        _done: &(),
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        Ok(())
    }

    async fn record_rejection_in(
        &self,
        _connection: &mut PgConnection,
        _action: &PendingAction,
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        Ok(())
    }
}

async fn postgres(
    pool: &PgPool,
) -> Result<impl DifferentialSubject<Command, Output = Observed>, TestError> {
    let product = Product::new(pool, instant())?;
    let mut owners = Vec::new();
    for _ in 0..OWNERS {
        let owner_id = owner(pool).await?;
        let callers = vec![
            product.asking_assistant(owner_id).await?,
            product.asking_token(owner_id).await?,
        ];
        owners.push((owner_id, callers));
    }
    let clock = product.clock.clone();
    let store = PostgresPendingActionStore::new(pool.clone(), AnswerOnly).with_clock(clock.clone());
    Ok(Driver {
        store: Arc::new(store),
        owners,
        clock,
        end: async move |owner_id: Uuid, caller: &Caller| {
            let via = caller.via().ok_or("a credential")?;
            match product.end(owner_id, via).await {
                Err(error) if !is_ended_before(&*error) => Err(error.to_string()),
                _ => Ok(()),
            }
        },
        numbers: HashMap::new(),
        ids: Vec::new(),
    })
}

fn is_ended_before(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    matches!(
        error.downcast_ref::<ClientGrantError>(),
        Some(ClientGrantError::NotFound)
    ) || matches!(
        error.downcast_ref::<ApiTokenError>(),
        Some(ApiTokenError::NotFound)
    )
}

mod memory {
    use baukit_auth::{ApiTokenService, NewApiToken, Principal};
    use baukit_test::InMemoryApiTokenStore;

    use super::*;

    async fn callers() -> Result<Vec<(Uuid, Vec<Caller>)>, TestError> {
        let tokens = ApiTokenService::new(Arc::new(InMemoryApiTokenStore::new()));
        let mut owners = Vec::new();
        for _ in 0..OWNERS {
            let owner_id = Uuid::now_v7();
            let mut callers = Vec::new();
            for _ in 0..CREDENTIALS {
                let expires_at = instant() + SignedDuration::from_hours(24);
                let token = NewApiToken::new("CLI", ["notes:delete"], expires_at);
                let issued = tokens.issue_at(owner_id, token, instant()).await?;
                let principal = Principal::from_stored_api_token("alice", issued.token);
                callers.push(Caller::from_principal(&principal));
            }
            owners.push((owner_id, callers));
        }
        Ok(owners)
    }

    pub async fn driver() -> Result<impl DifferentialSubject<Command, Output = Observed>, String> {
        let clock = MovedClock::at(instant());
        let store = InMemoryPendingActionStore::new(|action: &PendingAction| {
            if is_outdated(action) {
                Err(PendingActionError::Outdated)
            } else {
                Ok(())
            }
        })
        .with_clock(clock.clone());
        let store = Arc::new(store);
        let ending = Arc::clone(&store);
        Ok(Driver {
            store,
            owners: callers().await.map_err(|error| error.to_string())?,
            clock,
            end: async move |_: Uuid, caller: &Caller| {
                ending.end_credential(caller.via().ok_or("a credential")?);
                Ok(())
            },
            numbers: HashMap::new(),
            ids: Vec::new(),
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    prepare(&pool).await?;
    assert_differential(
        DifferentialConfig {
            seeds: STREAMS,
            ..DifferentialConfig::default()
        },
        || generate,
        async || postgres(&pool).await.map_err(|error| error.to_string()),
        memory::driver,
    )
    .await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_ended_credential_cancels_its_question_about_a_changed_note() -> Result<(), TestError> {
    let ask = |owner, credential, note, version| Command::Ask {
        owner,
        credential,
        note,
        version,
    };
    let stream = [
        Command::End {
            owner: 0,
            credential: 1,
        },
        ask(0, 0, 0, 1),
        ask(0, 1, 1, 1),
        ask(0, 0, 1, 2),
        ask(0, 1, 2, 1),
        ask(1, 1, 0, 2),
        Command::Approve {
            owner: 0,
            action: 3,
        },
    ];
    let (_container, pool) = fixture().await?;
    prepare(&pool).await?;
    let mut stored = postgres(&pool).await?;
    let mut fake = memory::driver().await?;
    let mut last = None;
    for command in &stream {
        let answer = stored.apply(command).await;
        assert_eq!(answer, fake.apply(command).await, "{command:?}");
        last = Some(answer);
    }
    let cancelled = Observed::Decided(PendingActionState::Cancelled);
    assert_eq!(last, Some(cancelled));
    Ok(())
}

#[tokio::test]
async fn generated_streams_reach_every_outcome() {
    let mut outcomes = BTreeSet::new();
    for seed in 0..STREAMS {
        let mut rng = DifferentialRng::new(seed);
        let mut driver = memory::driver().await.expect("driver");
        for _ in 0..DifferentialConfig::default().steps {
            outcomes.insert(match driver.apply(&generate(&mut rng)).await {
                Observed::Action(_, state, _, _) => state.as_str().to_owned(),
                Observed::Decided(state) => format!("already {}", state.as_str()),
                Observed::Listed(listed) if listed.len() > 2 => "listed several".to_owned(),
                Observed::Failed(error) => error,
                Observed::NotFound => "not found".to_owned(),
                Observed::Listed(_) | Observed::Waited => continue,
            });
        }
    }
    for outcome in [
        "pending",
        "done",
        "rejected",
        "already done",
        "already rejected",
        "already cancelled",
        "listed several",
        "not found",
        &PendingActionError::Outdated.to_string(),
        &PendingActionError::Rejected.to_string(),
    ] {
        assert!(outcomes.contains(outcome), "no stream reached {outcome}");
    }
}
