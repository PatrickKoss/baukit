use baukit_auth::{
    access::{Caller, Permission, Selection},
    pending_action::{ActionRun, ActionRunner, PendingAction, PendingActionStoreError},
};
use baukit_sync::trace::TracedRow;
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use {{ context.app_crate }}_ports::activity::ItemActivity;
use {{ context.app_crate }}_ports::pending_actions::DeleteItem;
use {{ context.app_crate }}_ports::permissions::ITEMS_DELETE;

use crate::{
    ITEMS_TABLE, PostgresItemRepository, TOMBSTONE_ITEM, allocate_revision, credentials,
    sync_owner_id,
};

/// Runs what the user approved, in the transaction of the approval. Add a kind of action here.
#[derive(Clone)]
pub struct ProductActionRunner {
    items: PostgresItemRepository,
}

impl ProductActionRunner {
    #[must_use]
    pub const fn new(items: PostgresItemRepository) -> Self {
        Self { items }
    }
}

/// An item that an approval deleted.
#[derive(Debug)]
pub struct DeletedItem {
    owner: Uuid,
    item: Uuid,
    revision: i64,
}

impl ActionRunner for ProductActionRunner {
    type Done = DeletedItem;

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
        baukit_erasure::begin_fenced_write(pool)
            .await
            .map_err(PendingActionStoreError::new)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        _caller: &Caller,
        action: &PendingAction,
    ) -> Result<ActionRun<DeletedItem>, PendingActionStoreError> {
        let Some(wanted) = DeleteItem::from_action(action) else {
            return Ok(ActionRun::Outdated);
        };
        let subject = credentials::subject(transaction, action.owner_id)
            .await
            .map_err(PendingActionStoreError::new)?;
        let Some(subject) = subject else {
            return Ok(ActionRun::Outdated);
        };
        let owner = sync_owner_id(&subject);
        let revision = allocate_revision(transaction, owner)
            .await
            .map_err(PendingActionStoreError::new)?;
        let unchanged = sqlx::query(
            "SELECT 1 FROM items \
             WHERE owner_id = $1 AND id = $2 AND revision = $3 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(owner)
        .bind(wanted.item_id)
        .bind(wanted.revision)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(PendingActionStoreError::new)?;
        if unchanged.is_none() {
            return Ok(ActionRun::Outdated);
        }
        sqlx::query(TOMBSTONE_ITEM)
            .bind(owner)
            .bind(wanted.item_id)
            .bind(revision)
            .bind(Selection::EVERY.as_sql())
            .execute(&mut **transaction)
            .await
            .map_err(PendingActionStoreError::new)?;
        Ok(ActionRun::Done(DeletedItem {
            owner,
            item: wanted.item_id,
            revision,
        }))
    }

    fn touched(&self, _action: &PendingAction, done: &DeletedItem) -> Vec<(Permission, Vec<Uuid>)> {
        vec![(ITEMS_DELETE, vec![done.item])]
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        _caller: &Caller,
        action: &PendingAction,
        done: &DeletedItem,
        at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        let item = Some(done.item);
        self.items
            .record_decision(connection, action, ItemActivity::Deleted, item, at)
            .await
            .map_err(PendingActionStoreError::new)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_rejection_in(
        &self,
        connection: &mut PgConnection,
        action: &PendingAction,
        at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        let Some(asked) = ItemActivity::asked_by(&action.kind) else {
            return Ok(());
        };
        self.items
            .record_decision(connection, action, asked, None, at)
            .await
            .map_err(PendingActionStoreError::new)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn commit(
        &self,
        transaction: Transaction<'static, Postgres>,
        done: DeletedItem,
    ) -> Result<(), PendingActionStoreError> {
        let row = TracedRow {
            table: ITEMS_TABLE,
            id: done.item,
            live: false,
        };
        self.items
            .commit_write(transaction, done.owner, done.revision, row)
            .await
            .map_err(PendingActionStoreError::new)
    }
}
