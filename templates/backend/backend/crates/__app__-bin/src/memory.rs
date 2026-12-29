use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

{% if context.auth_enabled %}use baukit_auth::access::{Caller, Selection};
{% endif %}use baukit_sync::horizon::{% if context.auth_enabled %}{PullCursorError, check_pull_cursor}{% else %}check_pull_cursor{% endif %};
use uuid::Uuid;

use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemChange;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::permissions::{ITEMS_DELETE, ITEMS_WRITE};
{% endif %}
/// An item, the order it was created in and the revision of its last write. A deleted item
/// keeps its entry as a tombstone.
#[derive(Clone)]
struct Stored {
    item: Item,
    created: u64,
    revision: i64,
    deleted: bool,
}

/// Items keyed by owner and id, like the `(owner_id, id)` primary key in Postgres.
#[derive(Default)]
struct State {
    items: BTreeMap<(String, Uuid), Stored>,
    revisions: BTreeMap<String, i64>,
{% if context.auth_enabled %}    horizons: BTreeMap<String, i64>,
{% endif %}    created: u64,
}

impl State {
    fn next_revision(&mut self, owner_id: &str) -> i64 {
        let counter = self.revisions.entry(owner_id.to_owned()).or_default();
        *counter += 1;
        *counter
    }

    fn live(&self, owner_id: &str, id: Uuid) -> Option<&Stored> {
        self.items
            .get(&(owner_id.to_owned(), id))
            .filter(|stored| !stored.deleted)
    }

    fn owned<'a>(&'a self, owner_id: &'a str) -> impl Iterator<Item = &'a Stored> + 'a {
        self.items
            .values()
            .filter(move |stored| stored.item.owner_id == owner_id)
    }
}

/// Item storage without a database. Writes allocate per-owner revisions and deletes leave
/// tombstones, so a sync pull behaves as it does against Postgres.
#[derive(Clone, Default)]
pub struct InMemoryItemRepository {
    state: Arc<RwLock<State>>,
}

impl InMemoryItemRepository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

{% if context.auth_enabled %}    /// Removes the owner's items and tombstones and raises the purge horizon past every revision
    /// handed out, as `PostgresProfileErasure` does, so an older cursor gets `ResyncRequired`.
    pub fn erase(&self, owner_id: &str) {
        let mut state = self.write();
        state.items.retain(|(owner, _), _| owner != owner_id);
        if state.revisions.contains_key(owner_id) {
            let horizon = state.next_revision(owner_id);
            state.horizons.insert(owner_id.to_owned(), horizon);
        }
    }

{% endif %}    fn read(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }
}

fn change(stored: &Stored) -> ItemChange {
    ItemChange {
        id: stored.item.id,
        revision: stored.revision,
        name: (!stored.deleted).then(|| stored.item.name.clone()),
    }
}

impl ItemRepository for InMemoryItemRepository {
{% if context.auth_enabled %}    async fn list(
        &self,
        owner_id: &str,
        selection: Selection<'_>,
    ) -> Result<Vec<Item>, RepositoryError> {
{% else %}    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
{% endif %}        let state = self.read();
        let mut live: Vec<&Stored> = state
            .owned(owner_id)
            .filter(|stored| !stored.deleted{% if context.auth_enabled %} && selection.allows(stored.item.id){% endif %})
            .collect();
        live.sort_by_key(|stored| (stored.created, stored.item.id));
        Ok(live.into_iter().map(|stored| stored.item.clone()).collect())
    }

{% if context.auth_enabled %}    async fn get(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<Item>, RepositoryError> {
{% else %}    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
{% endif %}        Ok(self
            .read()
            .live(owner_id, id)
{% if context.auth_enabled %}            .filter(|_| selection.allows(id))
{% endif %}            .map(|stored| stored.item.clone()))
    }

{% if context.auth_enabled %}    async fn revision(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<i64>, RepositoryError> {
        Ok(self
            .read()
            .live(owner_id, id)
            .filter(|_| selection.allows(id))
            .map(|stored| stored.revision))
    }

{% endif %}    async fn create({% if context.auth_enabled %}&self, caller: &Caller, item: Item{% else %}&self, item: Item{% endif %}) -> Result<Item, RepositoryError> {
{% if context.auth_enabled %}        if let Some(denial) = caller.selection_unsupported(&[ITEMS_WRITE], false) {
            return Err(RepositoryError::SelectionUnsupported(denial));
        }
{% endif %}        let mut state = self.write();
        let key = (item.owner_id.clone(), item.id);
        if state.items.contains_key(&key) {
            return Err(RepositoryError::Conflict);
        }
        let revision = state.next_revision(&item.owner_id);
        state.created += 1;
        let stored = Stored {
            item: item.clone(),
            created: state.created,
            revision,
            deleted: false,
        };
        state.items.insert(key, stored);
        Ok(item)
    }

    async fn update(&self, {% if context.auth_enabled %}caller: &Caller, {% endif %}item: Item) -> Result<Option<Item>, RepositoryError> {
        let mut state = self.write();
        let Some(created) = state
            .live(&item.owner_id, item.id)
{% if context.auth_enabled %}            .filter(|_| caller.selection(ITEMS_WRITE).allows(item.id))
{% endif %}            .map(|stored| stored.created)
        else {
            return Ok(None);
        };
        let revision = state.next_revision(&item.owner_id);
        let stored = Stored {
            item: item.clone(),
            created,
            revision,
            deleted: false,
        };
        state.items.insert((item.owner_id.clone(), item.id), stored);
        Ok(Some(item))
    }

    async fn delete({% if context.auth_enabled %}
        &self,
        caller: &Caller,
        owner_id: &str,
        id: Uuid,
    {% else %}&self, owner_id: &str, id: Uuid{% endif %}) -> Result<bool, RepositoryError> {
        let mut state = self.write();
{% if context.auth_enabled %}        let reached = caller.selection(ITEMS_DELETE).allows(id);
        if !reached || state.live(owner_id, id).is_none() {
{% else %}        if state.live(owner_id, id).is_none() {
{% endif %}            return Ok(false);
        }
        let revision = state.next_revision(owner_id);
        if let Some(stored) = state.items.get_mut(&(owner_id.to_owned(), id)) {
            stored.revision = revision;
            stored.deleted = true;
        }
        Ok(true)
    }

    async fn pull(&self, owner_id: &str, pull: ItemPull) -> Result<ItemPullPage, RepositoryError> {
        let state = self.read();
        let hi = state.revisions.get(owner_id).copied().unwrap_or_default();
{% if context.auth_enabled %}        let horizon = state.horizons.get(owner_id).copied().unwrap_or_default();
        check_pull_cursor(pull.after.revision, horizon).map_err(|error| match error {
            PullCursorError::ResyncRequired { horizon_revision } => {
                RepositoryError::ResyncRequired { horizon_revision }
            }
            _ => RepositoryError::InvalidCursor,
        })?;
{% else %}        check_pull_cursor(pull.after.revision, 0).map_err(|_| RepositoryError::InvalidCursor)?;
{% endif %}        if pull.after.revision > hi {
            return Err(RepositoryError::ResyncRequired {
                horizon_revision: hi,
            });
        }
        let mut changes: Vec<ItemChange> = state
            .owned(owner_id)
            .filter(|stored| pull.after < cursor_of(stored))
            .map(change)
            .collect();
        changes.sort_by_key(|change| (change.revision, change.id));
        changes.truncate(pull.limit.get());
        let last = changes
            .last()
            .filter(|_| changes.len() == pull.limit.get())
            .map(|change| SyncCursor {
                revision: change.revision,
                id: change.id,
            });
        Ok(ItemPullPage {
            more: last.is_some(),
            next: last.unwrap_or(SyncCursor::after_revision(hi)),
            changes,
            horizon_revision: None,
        })
    }

    async fn ready(&self) -> Result<(), RepositoryError> {
        Ok(())
    }
}

const fn cursor_of(stored: &Stored) -> SyncCursor {
    SyncCursor {
        revision: stored.revision,
        id: stored.item.id,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;

    const OWNER: &str = "owner";
    const TWO: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

{% if context.auth_enabled %}    fn session() -> Caller {
        Caller::from_principal(&baukit_auth::Principal::new(OWNER).with_session())
    }

{% endif %}    fn pull_after(after: SyncCursor) -> ItemPull {
        ItemPull {
            after,
            horizon_revision: None,
            limit: TWO,
            device: None,
        }
    }

    #[tokio::test]
    async fn pull_pages_changes_and_keeps_tombstones() -> Result<(), Box<dyn std::error::Error>> {
        let repository = InMemoryItemRepository::new();
        let first = repository
            .create({% if context.auth_enabled %}&session(), {% endif %}Item::new(Uuid::now_v7(), OWNER, "first")?)
            .await?;
        let second = repository
            .create({% if context.auth_enabled %}&session(), {% endif %}Item::new(Uuid::now_v7(), OWNER, "second")?)
            .await?;
        repository
            .create({% if context.auth_enabled %}&session(), {% endif %}Item::new(Uuid::now_v7(), "other", "hidden")?)
            .await?;
        assert!(repository.delete({% if context.auth_enabled %}&session(), {% endif %}OWNER, first.id).await?);

        let page = repository
            .pull(OWNER, pull_after(SyncCursor::after_revision(0)))
            .await?;
        assert_eq!(
            page.changes,
            vec![
                ItemChange {
                    id: second.id,
                    revision: 2,
                    name: Some("second".to_owned()),
                },
                ItemChange {
                    id: first.id,
                    revision: 3,
                    name: None,
                },
            ]
        );
        assert!(page.more);
        let rest = repository.pull(OWNER, pull_after(page.next)).await?;
        assert!(rest.changes.is_empty());
        assert!(!rest.more);
        assert_eq!(rest.next, SyncCursor::after_revision(3));
        Ok(())
    }

    #[tokio::test]
    async fn pull_rejects_cursors_outside_the_counter() -> Result<(), Box<dyn std::error::Error>> {
        let repository = InMemoryItemRepository::new();
        repository
            .create({% if context.auth_enabled %}&session(), {% endif %}Item::new(Uuid::now_v7(), OWNER, "first")?)
            .await?;
        let ahead = repository
            .pull(OWNER, pull_after(SyncCursor::after_revision(2)))
            .await;
        assert!(matches!(
            ahead,
            Err(RepositoryError::ResyncRequired {
                horizon_revision: 1
            })
        ));
        let negative = repository
            .pull(OWNER, pull_after(SyncCursor::after_revision(-1)))
            .await;
        assert!(matches!(negative, Err(RepositoryError::InvalidCursor)));
        Ok(())
    }
{% if context.auth_enabled %}
    #[tokio::test]
    async fn create_refuses_a_caller_limited_to_chosen_items()
    -> Result<(), Box<dyn std::error::Error>> {
        let repository = InMemoryItemRepository::new();
        let chosen = baukit_auth::access::ChosenObjects::new(BTreeMap::from([(
            "item".to_owned(),
            vec![Uuid::now_v7()],
        )]))?;
        let token = baukit_auth::ApiToken {
            id: Uuid::now_v7(),
            owner_id: Uuid::now_v7(),
            name: "script".to_owned(),
            display_prefix: "pat_test".to_owned(),
            grants: std::collections::BTreeSet::from([ITEMS_WRITE.as_str().to_owned()]),
            ask_first: std::collections::BTreeSet::new(),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: chosen,
            created_at: jiff::Timestamp::UNIX_EPOCH,
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
        };
        let limited = Caller::from_principal(&baukit_auth::Principal::from_api_token(OWNER, token));
        let refused = repository
            .create(&limited, Item::new(Uuid::now_v7(), OWNER, "blocked")?)
            .await;
        assert!(
            matches!(refused, Err(RepositoryError::SelectionUnsupported(_))),
            "{refused:?}"
        );
        assert!(repository.list(OWNER, Selection::EVERY).await?.is_empty());
        Ok(())
    }
{% endif %}}
