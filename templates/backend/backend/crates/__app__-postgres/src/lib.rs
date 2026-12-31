{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}{% if context.auth_enabled %}mod activity;
mod credentials;
mod erasure;
mod feed_scopes;
{% endif %}mod fenced;
{% if context.auth_enabled %}mod pending_actions;
mod selectable_items;
{% endif %}
{% if context.auth_enabled %}pub use activity::ItemLabels;
pub use erasure::PostgresProfileErasure;
pub use feed_scopes::{FeedClientGrants, FeedSignIns};
pub use pending_actions::{DeletedItem, ProductActionRunner};
pub use selectable_items::SelectableItems;

use baukit_auth::access::{Caller, Selection, Touches};
{% endif %}{% if context.worker %}use baukit_jobs::{JobTrace, NewJob, PostgresJobStore};

{% endif %}use baukit_sync::{
    horizon::PullCursorError,
    pull::{PullCursor, PullWindow, merge_pull_page},
    purge::{PullGuardError, TombstoneTable},
    trace::{PullIsolation, SyncTrace, TracedRow},
};
use sqlx::{PgPool, Postgres, Transaction, pool::PoolConnection};
use uuid::Uuid;

{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemChange;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_domain::SyncCursor;
{% if context.worker %}use {{ context.app_crate }}_ports::ITEM_CREATED_JOB_TYPE;
use {{ context.app_crate }}_ports::ItemCreatedJob;
{% endif %}use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
use {{ context.app_crate }}_ports::activity::ItemActivity;
use {{ context.app_crate }}_ports::permissions::{ITEMS_DELETE, ITEMS_WRITE};
{% endif %}
#[derive(Clone)]
pub struct PostgresItemRepository {
    pool: PgPool,
    sync_trace: SyncTrace,
{% if context.worker %}    job_trace: JobTrace,
{% endif %}}

impl PostgresItemRepository {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            sync_trace: SyncTrace::disabled(),
{% if context.worker %}            job_trace: JobTrace::disabled(),
{% endif %}        }
    }

    /// Writes the item writes and pulls to the process's SyncPull trace.
    #[must_use]
    pub fn with_sync_trace(mut self, sync_trace: SyncTrace) -> Self {
        self.sync_trace = sync_trace;
        self
    }
{% if context.worker %}
    /// Writes the jobs this repository enqueues to the process's trace.
    #[must_use]
    pub fn with_job_trace(mut self, job_trace: JobTrace) -> Self {
        self.job_trace = job_trace;
        self
    }
{% endif %}
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn connection(&self) -> Result<PoolConnection<Postgres>, RepositoryError> {
        baukit_ops::acquire(&self.pool)
            .await
            .map_err(RepositoryError::unavailable)
    }
}{% if context.auth_enabled %}

#[derive(Clone)]
pub struct PostgresUserRepository {
    pool: PgPool,
    erasures: baukit_erasure::PostgresErasureStore,
}

impl PostgresUserRepository {
    pub fn new(pool: PgPool, erasures: baukit_erasure::PostgresErasureStore) -> Self {
        Self { pool, erasures }
    }
}{% endif %}

type ItemRow = (Uuid, String);
type ChangeRow = (Uuid, i64, Option<String>, bool);

/// The `items` table's index in the sync trace.
const ITEMS_TABLE: usize = 0;

/// Tables whose tombstones the maintenance run purges, children before parents.
pub const SYNCED_TABLES: &[TombstoneTable] = &[TombstoneTable::new(
    "items",
    "SELECT id, owner_id, revision FROM items WHERE deleted_at < $1 \
     ORDER BY deleted_at, id LIMIT $2 FOR UPDATE SKIP LOCKED",
    "DELETE FROM items item USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id) \
     WHERE item.id = purged.id AND item.owner_id = purged.owner_id",
)];

/// Namespace of the UUIDv5 that keys an owner's sync counter and rows.
const OWNER_NAMESPACE: Uuid = Uuid::from_u128(0x6a3f_2c1e_8d4b_4f7a_9e05_b1c2_d3e4_f5a6);

const TOMBSTONE_ITEM: &str = "UPDATE items SET name = NULL, deleted_at = now(), updated_at = GREATEST(now(), items.updated_at + interval '1 millisecond'), revision = $3 WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL{% if context.auth_enabled %} AND ($4::uuid[] IS NULL OR id = ANY($4)){% endif %}";

/// The `owner_id` of an owner's items and sync counter: a UUIDv5 of the owner key, so every
/// replica derives the same partition without a lookup.
#[must_use]
pub fn sync_owner_id(owner_id: &str) -> Uuid {
    Uuid::new_v5(&OWNER_NAMESPACE, owner_id.as_bytes())
}

{% if context.worker %}fn created_job_key(owner_id: Uuid, item_id: Uuid) -> String {
    let scoped = Uuid::new_v5(&owner_id, item_id.as_bytes());
    format!("item-created:{scoped}")
}

{% endif %}fn item_from_row(owner_id: &str, (id, name): ItemRow) -> Item {
    Item {
        id,
        owner_id: owner_id.to_owned(),
        name,
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("23505")
}

fn create_error(error: sqlx::Error) -> RepositoryError {
    if is_unique_violation(&error) {
        RepositoryError::Conflict
    } else {
        RepositoryError::unavailable(error)
    }
}

fn pull_error(error: PullGuardError) -> RepositoryError {
    match error {
        PullGuardError::Cursor(PullCursorError::ResyncRequired { horizon_revision }) => {
            RepositoryError::ResyncRequired { horizon_revision }
        }
        PullGuardError::Cursor(_) => RepositoryError::InvalidCursor,
        error => RepositoryError::unavailable(error),
    }
}

/// The owner's item changes inside the pull window, at most `limit` of them.
async fn read_items(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    window: &PullWindow,
    limit: i64,
) -> Result<Vec<ChangeRow>, sqlx::Error> {
    sqlx::query_as::<_, ChangeRow>(
        "SELECT id, revision, name, deleted_at IS NOT NULL FROM items \
         WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4) \
         ORDER BY revision, id LIMIT $5",
    )
    .bind(owner)
    .bind(window.hi)
    .bind(window.after.revision)
    .bind(window.after.id)
    .bind(limit)
    .fetch_all(&mut **transaction)
    .await
}

/// Allocates the owner's next revision in the write's transaction.
async fn allocate_revision(
    transaction: &mut Transaction<'_, Postgres>,
    owner: Uuid,
) -> Result<i64, RepositoryError> {
    baukit_sync::ensure_owner(transaction, owner)
        .await
        .map_err(RepositoryError::unavailable)?;
    baukit_sync::next_revision(transaction, owner)
        .await
        .map_err(RepositoryError::unavailable)
}

impl PostgresItemRepository {
    async fn commit_write(
        &self,
        transaction: Transaction<'_, Postgres>,
        owner: Uuid,
        revision: i64,
        row: TracedRow,
    ) -> Result<(), RepositoryError> {
        self.sync_trace
            .commit_write(transaction, owner, revision, &[row])
            .await
            .map_err(RepositoryError::unavailable)
    }
}

impl ItemRepository for PostgresItemRepository {
    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    async fn list(
        &self,
        owner_id: &str,
        selection: Selection<'_>,
    ) -> Result<Vec<Item>, RepositoryError> {
{% else %}    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
{% endif %}        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "SELECT id, name FROM items WHERE owner_id = $1 AND deleted_at IS NULL \
{% if context.auth_enabled %}             AND ($2::uuid[] IS NULL OR id = ANY($2)) \
{% endif %}             ORDER BY created_at, id",
        )
        .bind(sync_owner_id(owner_id))
{% if context.auth_enabled %}        .bind(selection.as_sql())
{% endif %}        .fetch_all(&mut *connection)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| item_from_row(owner_id, row))
                .collect()
        })
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    async fn get(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<Item>, RepositoryError> {
{% else %}    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
{% endif %}        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
{% if context.auth_enabled %}            "SELECT id, name FROM items WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL \
             AND ($3::uuid[] IS NULL OR id = ANY($3))",
{% else %}            "SELECT id, name FROM items WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL",
{% endif %}        )
        .bind(sync_owner_id(owner_id))
        .bind(id)
{% if context.auth_enabled %}        .bind(selection.as_sql())
{% endif %}        .fetch_optional(&mut *connection)
        .await
        .map(|row| row.map(|row| item_from_row(owner_id, row)))
        .map_err(RepositoryError::unavailable)
    }

{% if context.auth_enabled %}    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revision(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<i64>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_scalar(
            "SELECT revision FROM items WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL \
             AND ($3::uuid[] IS NULL OR id = ANY($3))",
        )
        .bind(sync_owner_id(owner_id))
        .bind(id)
        .bind(selection.as_sql())
        .fetch_optional(&mut *connection)
        .await
        .map_err(RepositoryError::unavailable)
    }

{% endif %}    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn create({% if context.auth_enabled %}&self, caller: &Caller, item: Item{% else %}&self, item: Item{% endif %}) -> Result<Item, RepositoryError> {
        let owner = sync_owner_id(&item.owner_id);
        let mut transaction = fenced::begin_write(&self.pool).await?;
        let revision = allocate_revision(&mut transaction, owner).await?;
        let created = sqlx::query_as::<_, ItemRow>(
            "INSERT INTO items (owner_id, id, name, revision) VALUES ($1, $2, $3, $4) \
             RETURNING id, name",
        )
        .bind(owner)
        .bind(item.id)
        .bind(&item.name)
        .bind(revision)
        .fetch_one(&mut *transaction)
        .await
        .map(|row| item_from_row(&item.owner_id, row))
        .map_err(create_error)?;
{% if context.worker %}        let payload = serde_json::to_value(ItemCreatedJob {
            item_id: created.id,
{% if context.auth_enabled %}            requested_by: credentials::requester(&mut transaction, caller, &item.owner_id).await?,
{% endif %}        })
        .map_err(RepositoryError::unavailable)?;
        PostgresJobStore::new(self.pool.clone())
            .with_trace(&self.job_trace)
            .enqueue_in_transaction(
                &mut transaction,
                NewJob::new(ITEM_CREATED_JOB_TYPE, payload, 3)
                    .idempotency_key(created_job_key(owner, created.id)),
            )
            .await
            .map_err(RepositoryError::unavailable)?;
{% endif %}{% if context.auth_enabled %}        credentials::recheck(&mut transaction, caller, &item.owner_id, &[ITEMS_WRITE]).await?;
        self.record_activity(
            &mut transaction,
            caller,
            &item.owner_id,
            ItemActivity::Created,
            created.id,
        )
        .await?;
{% endif %}        let row = TracedRow {
            table: ITEMS_TABLE,
            id: created.id,
            live: true,
        };
        self.commit_write(transaction, owner, revision, row).await?;
        Ok(created)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn update(&self, {% if context.auth_enabled %}caller: &Caller, {% endif %}item: Item) -> Result<Option<Item>, RepositoryError> {
        let owner = sync_owner_id(&item.owner_id);
        let mut transaction = fenced::begin_write(&self.pool).await?;
        let revision = allocate_revision(&mut transaction, owner).await?;
        let updated = sqlx::query_as::<_, ItemRow>(
            "UPDATE items SET name = $3, revision = $4, \
             updated_at = GREATEST(now(), items.updated_at + interval '1 millisecond') \
             WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL \
{% if context.auth_enabled %}             AND ($5::uuid[] IS NULL OR id = ANY($5)) \
{% endif %}             RETURNING id, name",
        )
        .bind(owner)
        .bind(item.id)
        .bind(&item.name)
        .bind(revision)
{% if context.auth_enabled %}        .bind(caller.selection(ITEMS_WRITE).as_sql())
{% endif %}        .fetch_optional(&mut *transaction)
        .await
        .map_err(RepositoryError::unavailable)?;
        let Some(updated) = updated else {
            return Ok(None);
        };
{% if context.auth_enabled %}        let changed = [updated.0];
        let touched = [Touches::new(ITEMS_WRITE, &changed)];
        credentials::recheck_objects(&mut transaction, caller, &item.owner_id, &touched).await?;
        self.record_activity(
            &mut transaction,
            caller,
            &item.owner_id,
            ItemActivity::Updated,
            updated.0,
        )
        .await?;
{% endif %}        let row = TracedRow {
            table: ITEMS_TABLE,
            id: updated.0,
            live: true,
        };
        self.commit_write(transaction, owner, revision, row).await?;
        Ok(Some(item_from_row(&item.owner_id, updated)))
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn delete({% if context.auth_enabled %}
        &self,
        caller: &Caller,
        owner_id: &str,
        id: Uuid,
    {% else %}&self, owner_id: &str, id: Uuid{% endif %}) -> Result<bool, RepositoryError> {
        let owner = sync_owner_id(owner_id);
        let mut transaction = fenced::begin_write(&self.pool).await?;
        let revision = allocate_revision(&mut transaction, owner).await?;
        let tombstoned = sqlx::query(TOMBSTONE_ITEM)
            .bind(owner)
            .bind(id)
            .bind(revision)
{% if context.auth_enabled %}            .bind(caller.selection(ITEMS_DELETE).as_sql())
{% endif %}            .execute(&mut *transaction)
            .await
            .map_err(RepositoryError::unavailable)?;
        if tombstoned.rows_affected() != 1 {
            return Ok(false);
        }
{% if context.auth_enabled %}        let deleted = [id];
        let touched = [Touches::new(ITEMS_DELETE, &deleted)];
        credentials::recheck_objects(&mut transaction, caller, owner_id, &touched).await?;
        self.record_activity(
            &mut transaction,
            caller,
            owner_id,
            ItemActivity::Deleted,
            id,
        )
        .await?;
{% endif %}        let row = TracedRow {
            table: ITEMS_TABLE,
            id,
            live: false,
        };
        self.commit_write(transaction, owner, revision, row).await?;
        Ok(true)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn pull(&self, owner_id: &str, pull: ItemPull) -> Result<ItemPullPage, RepositoryError> {
        let owner = sync_owner_id(owner_id);
        let limit = i64::try_from(pull.limit.get()).map_err(RepositoryError::unavailable)?;
        let mut transaction = baukit_ops::begin(&self.pool)
            .await
            .map_err(RepositoryError::unavailable)?;
        let after = PullCursor::after_row(pull.after.revision, pull.after.id);
        let trace = match pull.device {
            Some(device) => self.sync_trace.for_client(&device.to_string()),
            None => self.sync_trace.clone(),
        };
        let window = trace
            .open_pull_window(
                &mut transaction,
                owner,
                after,
                pull.horizon_revision,
                PullIsolation::ReadCommitted,
            )
            .await
            .map_err(pull_error)?;
        let rows = match read_items(&mut transaction, owner, &window, limit).await {
            Ok(rows) => rows,
            Err(error) => {
                trace.pull_failed(owner).await;
                return Err(RepositoryError::unavailable(error));
            }
        };
        let traced: Vec<(TracedRow, i64)> = rows
            .iter()
            .map(|&(id, revision, _, deleted)| {
                let row = TracedRow {
                    table: ITEMS_TABLE,
                    id,
                    live: !deleted,
                };
                (row, revision)
            })
            .collect();
        trace
            .table_read(owner, ITEMS_TABLE, pull.limit, &traced)
            .await;
        let page = merge_pull_page(&window, vec![rows], pull.limit, |&(id, revision, ..)| {
            PullCursor::after_row(revision, id)
        });
        trace
            .page_served(owner, &window, &page.next, page.more)
            .await;
        transaction
            .commit()
            .await
            .map_err(RepositoryError::unavailable)?;
        Ok(ItemPullPage {
            changes: page
                .rows
                .into_iter()
                .map(|(id, revision, name, deleted)| ItemChange {
                    id,
                    revision,
                    name: name.filter(|_| !deleted),
                })
                .collect(),
            next: SyncCursor {
                revision: page.next.revision,
                id: page.next.id,
            },
            more: page.more,
            horizon_revision: window.pass_horizon(&page.next),
        })
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn ready(&self) -> Result<(), RepositoryError> {
        self.connection().await.map(|_| ())
    }
}{% if context.auth_enabled %}

impl UserRepository for PostgresUserRepository {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn resolve_subject(
        &self,
        subject: String,
        authenticated_at: Option<jiff::Timestamp>,
    ) -> Result<InternalUser, RepositoryError> {
        let mut transaction = baukit_ops::begin(&self.pool)
            .await
            .map_err(RepositoryError::unavailable)?;
        self.erasures
            .guard_subject(&mut transaction, &subject, authenticated_at)
            .await
            .map_err(|error| {
                if matches!(error, baukit_erasure::ErasureError::ProfileErased) {
                    RepositoryError::ProfileErased
                } else {
                    RepositoryError::unavailable(error)
                }
            })?;
        let id = credentials::ensure_user_id(&mut transaction, &subject)
            .await
            .map_err(RepositoryError::unavailable)?;
        transaction
            .commit()
            .await
            .map_err(RepositoryError::unavailable)?;
        Ok(InternalUser { id, subject })
    }
}{% endif %}
