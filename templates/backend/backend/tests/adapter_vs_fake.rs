//! Holds `InMemoryItemRepository` equal to `PostgresItemRepository`: one generated command
//! stream runs against both, and every output must match. A product store with an in-memory
//! fake gets the same test: a `DifferentialSubject` per implementation and a command generator.

use std::{collections::BTreeMap, error::Error, num::NonZeroUsize};

{% if context.auth_enabled %}use baukit_auth::access::Selection;
{% endif %}use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use uuid::Uuid;

{% if context.auth_enabled %}use crate::support::{database, sessions};
{% else %}use crate::support::database;
{% endif %}
use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemChange;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_postgres::PostgresItemRepository;

const OWNERS: u64 = 2;
const ITEM_IDS: u64 = 4;
const NAMES: [&str; 3] = ["first", "second", "third"];
const CURSOR_REVISIONS: u64 = 12;
const MAX_LIMIT: u64 = 3;
const RESET: &str = "TRUNCATE items, sync_purge_horizons, sync_revisions CASCADE";

/// Owners and items are small indexes, so a shrunk stream still names the same rows.
#[derive(Clone, Debug)]
enum Command {
    Create {
        owner: u64,
        item: u64,
        name: usize,
    },
    Update {
        owner: u64,
        item: u64,
        name: usize,
    },
    Delete {
        owner: u64,
        item: u64,
    },
    Get {
        owner: u64,
        item: u64,
    },
    List {
        owner: u64,
    },
    PullFrom {
        owner: u64,
        revision: i64,
        limit: u64,
    },
    PullNext {
        owner: u64,
        limit: u64,
    },
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let owner = rng.below(OWNERS);
    let item = rng.below(ITEM_IDS);
    let name = rng.index(NAMES.len());
    let limit = rng.below(MAX_LIMIT) + 1;
    match rng.below(10) {
        0..=2 => Command::Create { owner, item, name },
        3 => Command::Update { owner, item, name },
        4 => Command::Delete { owner, item },
        5 => Command::Get { owner, item },
        6 => Command::List { owner },
        7 => Command::PullFrom {
            owner,
            revision: i64::try_from(rng.below(CURSOR_REVISIONS)).unwrap_or(0) - 1,
            limit,
        },
        _ => Command::PullNext { owner, limit },
    }
}

#[derive(Debug, PartialEq)]
enum Observed {
    Item(Option<Item>),
    Items(Vec<Item>),
    Deleted(bool),
    Page {
        changes: Vec<ItemChange>,
        next: SyncCursor,
        more: bool,
    },
    Refused(String),
}

fn owner_key(owner: u64) -> String {
    format!("owner-{owner}")
}

fn item_id(item: u64) -> Uuid {
    Uuid::from_u128(u128::from(item) + 1)
}

fn refused(error: &RepositoryError) -> Observed {
    Observed::Refused(match error {
        RepositoryError::Unavailable(source) => format!("unavailable: {source}"),
        other => format!("{other:?}"),
    })
}

fn observe<T>(result: Result<T, RepositoryError>, map: impl FnOnce(T) -> Observed) -> Observed {
    result.map_or_else(|error| refused(&error), map)
}

fn pull(after: SyncCursor, limit: u64) -> ItemPull {
    let limit = usize::try_from(limit)
        .ok()
        .and_then(NonZeroUsize::new)
        .unwrap_or(NonZeroUsize::MIN);
    ItemPull {
        after,
        horizon_revision: None,
        limit,
        device: None,
    }
}

/// One repository plus the cursor each owner's last page ended at.
struct Subject<R> {
    repository: R,
    cursors: BTreeMap<u64, SyncCursor>,
}

impl<R: ItemRepository> Subject<R> {
    fn new(repository: R) -> Self {
        Self {
            repository,
            cursors: BTreeMap::new(),
        }
    }

    async fn pull_page(&mut self, owner: u64, after: SyncCursor, limit: u64) -> Observed {
        let page = self
            .repository
            .pull(&owner_key(owner), pull(after, limit))
            .await;
        observe(page, |page| {
            self.cursors.insert(owner, page.next);
            Observed::Page {
                changes: page.changes,
                next: page.next,
                more: page.more,
            }
        })
    }
}

fn named_item(owner: u64, item: u64, name: usize) -> Result<Item, Observed> {
    let name = NAMES
        .get(name)
        .ok_or_else(|| Observed::Refused(format!("no name {name}")))?;
    Item::new(item_id(item), owner_key(owner), *name)
        .map_err(|error| Observed::Refused(error.to_string()))
}

impl<R: ItemRepository> DifferentialSubject<Command> for Subject<R> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let repository = &self.repository;
        match *command {
            Command::Create { owner, item, name } => match named_item(owner, item, name) {
{% if context.auth_enabled %}                Ok(item) => observe(
                    sessions::system_writes(repository.create(&sessions::caller(), item)).await,
                    |item| Observed::Item(Some(item)),
                ),
{% else %}                Ok(item) => observe(repository.create(item).await, |item| {
                    Observed::Item(Some(item))
                }),
{% endif %}                Err(refused) => refused,
            },
            Command::Update { owner, item, name } => match named_item(owner, item, name) {
{% if context.auth_enabled %}                Ok(item) => observe(
                    sessions::system_writes(repository.update(&sessions::caller(), item)).await,
                    Observed::Item,
                ),
{% else %}                Ok(item) => observe(repository.update(item).await, Observed::Item),
{% endif %}                Err(refused) => refused,
            },
            Command::Delete { owner, item } => observe(
{% if context.auth_enabled %}                sessions::system_writes(repository.delete(
                    &sessions::caller(),
                    &owner_key(owner),
                    item_id(item),
                ))
                .await,
{% else %}                repository.delete(&owner_key(owner), item_id(item)).await,
{% endif %}                Observed::Deleted,
            ),
            Command::Get { owner, item } => observe(
{% if context.auth_enabled %}                repository
                    .get(&owner_key(owner), item_id(item), Selection::EVERY)
                    .await,
{% else %}                repository.get(&owner_key(owner), item_id(item)).await,
{% endif %}                Observed::Item,
            ),
{% if context.auth_enabled %}            Command::List { owner } => observe(
                repository.list(&owner_key(owner), Selection::EVERY).await,
                Observed::Items,
            ),
{% else %}            Command::List { owner } => {
                observe(repository.list(&owner_key(owner)).await, Observed::Items)
            }
{% endif %}            Command::PullFrom {
                owner,
                revision,
                limit,
            } => {
                self.pull_page(owner, SyncCursor::after_revision(revision), limit)
                    .await
            }
            Command::PullNext { owner, limit } => {
                let after = self
                    .cursors
                    .get(&owner)
                    .copied()
                    .unwrap_or(SyncCursor::after_revision(0));
                self.pull_page(owner, after, limit).await
            }
        }
    }
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL adapter verification"]
async fn in_memory_items_match_postgres() -> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    let owner = database::owner_pool(&fixture).await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            sqlx::query(RESET).execute(&owner).await?;
            Ok::<_, sqlx::Error>(Subject::new(PostgresItemRepository::new(pool.clone())))
        },
        async || Ok::<_, sqlx::Error>(Subject::new(InMemoryItemRepository::new())),
    )
    .await;
    Ok(())
}
