//! Runs `ItemService` on `InMemoryItemRepository` through seeded schedules: writers create, rename
//! and delete items of two owners while sync clients pull pages and crash. After every choice the
//! store must hold what the writers wrote, and a client that has pulled to the end must hold the
//! owner's items. A failure prints `BAUKIT_SIM_SEED=<n>`; `make sim` with that variable replays it.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

{% if context.auth_enabled %}use baukit_auth::access::Selection;
{% endif %}use baukit_sim::{
    SimClock, SimConfig, SimContext, SimError, Simulation, Violation, ensure, run_env_seeds,
};
use baukit_test::SeededSecretRng;
use uuid::Uuid;

{% if context.auth_enabled %}use crate::support::sessions;

{% endif %}use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::ServiceError;

const SEEDS: u64 = 200;
const OWNER_A: &str = "owner-a";
const OWNER_B: &str = "owner-b";
const OWNERS: [&str; 2] = [OWNER_A, OWNER_B];
const CLIENTS: usize = 3;
const WRITERS: usize = 2;
const NAMES: u64 = 3;
const WRITE_KINDS: u64 = 3;
const PAGE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

type Items = BTreeMap<Uuid, String>;

fn owner(actor: usize) -> &'static str {
    if actor.is_multiple_of(OWNERS.len()) {
        OWNER_A
    } else {
        OWNER_B
    }
}

fn violation(action: &str, error: &ServiceError) -> Violation {
    Violation::new(format!("{action} failed: {error}"))
}

/// A device's copy of one owner's items and the cursor it pulls after.
struct Client {
    owner: &'static str,
    cursor: SyncCursor,
    replica: Items,
}

impl Client {
    fn new(owner: &'static str) -> Self {
        Self {
            owner,
            cursor: SyncCursor::after_revision(0),
            replica: Items::new(),
        }
    }
}

struct ItemSync {
    service: ItemService<InMemoryItemRepository, SimClock, SeededSecretRng>,
    clients: Vec<Client>,
    expected: BTreeMap<&'static str, Items>,
}

impl ItemSync {
    fn new(context: &SimContext) -> Self {
        Self {
            service: ItemService::new(
                Arc::new(InMemoryItemRepository::new()),
                context.clock(),
                SeededSecretRng::with_seed(context.seed()),
            ),
            clients: (0..CLIENTS)
                .map(|client| Client::new(owner(client)))
                .collect(),
            expected: OWNERS
                .into_iter()
                .map(|owner| (owner, Items::new()))
                .collect(),
        }
    }

    async fn write(&mut self, writer: usize, context: &mut SimContext) -> Result<(), Violation> {
        let owner = owner(writer);
        let name = format!("item {}", context.below(NAMES));
        let expected = self.expected.entry(owner).or_default();
        let known: Vec<Uuid> = expected.keys().copied().collect();
        let target = known.get(context.index(known.len())).copied();
        match (context.below(WRITE_KINDS), target) {
            (1, Some(id)) => {
                let item = self
                    .service
                    .update({% if context.auth_enabled %}&sessions::caller(), {% endif %}owner, id, name)
                    .await
                    .map_err(|error| violation("update", &error))?;
                expected.insert(id, item.name);
            }
            (2, Some(id)) => {
                self.service
                    .delete({% if context.auth_enabled %}&sessions::caller(), {% endif %}owner, id)
                    .await
                    .map_err(|error| violation("delete", &error))?;
                expected.remove(&id);
            }
            _ => {
                let item = self
                    .service
                    .create({% if context.auth_enabled %}&sessions::caller(), {% endif %}owner, name)
                    .await
                    .map_err(|error| violation("create", &error))?;
                expected.insert(item.id, item.name);
            }
        }
        Ok(())
    }

    async fn pull(&mut self, index: usize) -> Result<(), Violation> {
        let Some(client) = self.clients.get_mut(index) else {
            return Ok(());
        };
        let pull = ItemPull {
            after: client.cursor,
            horizon_revision: None,
            limit: PAGE,
            device: None,
        };
        let page = self
            .service
            .pull(client.owner, pull)
            .await
            .map_err(|error| violation("pull", &error))?;
        for change in page.changes {
            let position = SyncCursor {
                revision: change.revision,
                id: change.id,
            };
            ensure(position > client.cursor, || {
                format!(
                    "client {index} got {position:?}, not after its cursor {:?}",
                    client.cursor
                )
            })?;
            client.cursor = position;
            match change.name {
                Some(name) => client.replica.insert(change.id, name),
                None => client.replica.remove(&change.id),
            };
        }
        client.cursor = page.next;
        if page.more {
            return Ok(());
        }
        let expected = self
            .expected
            .get(client.owner)
            .ok_or_else(|| Violation::new(format!("client {index} pulls for an unknown owner")))?;
        ensure(client.replica == *expected, || {
            format!(
                "client {index} pulled to the end but holds {:?}, the store holds {expected:?}",
                client.replica
            )
        })
    }
}

impl Simulation for ItemSync {
    fn actors(&self) -> usize {
        CLIENTS + WRITERS
    }

    async fn setup(&mut self, _: &mut SimContext) -> Result<(), Violation> {
        Ok(())
    }

    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        match actor.checked_sub(CLIENTS) {
            Some(writer) => self.write(writer, context).await,
            None => self.pull(actor).await,
        }
    }

    async fn crash(&mut self, actor: usize, _: &mut SimContext) -> Result<(), Violation> {
        if let Some(client) = self.clients.get_mut(actor) {
            *client = Client::new(client.owner);
        }
        Ok(())
    }

    async fn check(&mut self, _: &SimContext) -> Result<(), Violation> {
        for (owner, expected) in &self.expected {
            let listed: Items = self
                .service
                .list(owner{% if context.auth_enabled %}, Selection::EVERY{% endif %})
                .await
                .map_err(|error| violation("list", &error))?
                .into_iter()
                .map(|item| (item.id, item.name))
                .collect();
            ensure(listed == *expected, || {
                format!("{owner} lists {listed:?}, the writers wrote {expected:?}")
            })?;
        }
        Ok(())
    }
}

#[test]
fn item_sync_converges_on_every_seed() -> Result<(), SimError> {
    run_env_seeds(&SimConfig::new("item_sync"), SEEDS, ItemSync::new)?;
    Ok(())
}
