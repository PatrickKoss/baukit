{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}mod fenced;

{% if context.worker %}use baukit_jobs::{JobTrace, NewJob, PostgresJobStore};

{% endif %}use baukit_sync::{
    horizon::PullCursorError,
    pull::{PullCursor, PullWindow, merge_pull_page},
    purge::{PullGuardError, TombstoneTable},
    trace::{PullIsolation, SyncTrace, TracedRow},
};
use sqlx::{PgPool, Postgres, Transaction, pool::PoolConnection};
use uuid::Uuid;

{% if context.worker %}use {{ context.app_crate }}_domain::ITEM_CREATED_JOB_TYPE;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemChange;
{% if context.worker %}use {{ context.app_crate }}_domain::ItemCreatedJob;
{% endif %}use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_domain::SyncCursor;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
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

const TOMBSTONE_ITEM: &str = "UPDATE items SET name = NULL, deleted_at = now(), updated_at = GREATEST(now(), items.updated_at + interval '1 millisecond'), revision = $3 WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL";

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
    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "SELECT id, name FROM items WHERE owner_id = $1 AND deleted_at IS NULL \
             ORDER BY created_at, id",
        )
        .bind(sync_owner_id(owner_id))
        .fetch_all(&mut *connection)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| item_from_row(owner_id, row))
                .collect()
        })
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "SELECT id, name FROM items WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL",
        )
        .bind(sync_owner_id(owner_id))
        .bind(id)
        .fetch_optional(&mut *connection)
        .await
        .map(|row| row.map(|row| item_from_row(owner_id, row)))
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn create(&self, item: Item) -> Result<Item, RepositoryError> {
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
        })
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
{% endif %}        let row = TracedRow {
            table: ITEMS_TABLE,
            id: created.id,
            live: true,
        };
        self.commit_write(transaction, owner, revision, row).await?;
        Ok(created)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn update(&self, item: Item) -> Result<Option<Item>, RepositoryError> {
        let owner = sync_owner_id(&item.owner_id);
        let mut transaction = fenced::begin_write(&self.pool).await?;
        let revision = allocate_revision(&mut transaction, owner).await?;
        let updated = sqlx::query_as::<_, ItemRow>(
            "UPDATE items SET name = $3, revision = $4, \
             updated_at = GREATEST(now(), items.updated_at + interval '1 millisecond') \
             WHERE owner_id = $1 AND id = $2 AND deleted_at IS NULL \
             RETURNING id, name",
        )
        .bind(owner)
        .bind(item.id)
        .bind(&item.name)
        .bind(revision)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(RepositoryError::unavailable)?;
        let Some(updated) = updated else {
            return Ok(None);
        };
        let row = TracedRow {
            table: ITEMS_TABLE,
            id: updated.0,
            live: true,
        };
        self.commit_write(transaction, owner, revision, row).await?;
        Ok(Some(item_from_row(&item.owner_id, updated)))
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn delete(&self, owner_id: &str, id: Uuid) -> Result<bool, RepositoryError> {
        let owner = sync_owner_id(owner_id);
        let mut transaction = fenced::begin_write(&self.pool).await?;
        let revision = allocate_revision(&mut transaction, owner).await?;
        let tombstoned = sqlx::query(TOMBSTONE_ITEM)
            .bind(owner)
            .bind(id)
            .bind(revision)
            .execute(&mut *transaction)
            .await
            .map_err(RepositoryError::unavailable)?;
        if tombstoned.rows_affected() != 1 {
            return Ok(false);
        }
        let row = TracedRow {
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
        let (id, subject) = sqlx::query_as::<_, (Uuid, String)>(
            "INSERT INTO user_identities (user_id, subject) VALUES ($1, $2) \
             ON CONFLICT (subject) DO UPDATE SET subject = EXCLUDED.subject \
             RETURNING user_id, subject",
        )
        .bind(Uuid::now_v7())
        .bind(subject)
        .fetch_one(&mut *transaction)
        .await
        .map_err(RepositoryError::unavailable)?;
        transaction
            .commit()
            .await
            .map_err(RepositoryError::unavailable)?;
        Ok(InternalUser { id, subject })
    }
}{% endif %}{% if context.auth_enabled %}

#[derive(Clone, Debug, Default)]
pub struct PostgresProfileErasure {
    sync_trace: SyncTrace,
{% if context.platform %}    identity_domain: Option<String>,
{% endif %}}

impl PostgresProfileErasure {
    #[must_use]
    pub fn with_sync_trace(mut self, sync_trace: SyncTrace) -> Self {
        self.sync_trace = sync_trace;
        self
    }
{% if context.platform %}
    /// Erases and fences the hub's subject `<identity_domain>|<subject>` together with the account.
    #[must_use]
    pub fn with_identity_domain(mut self, identity_domain: Option<String>) -> Self {
        self.identity_domain = identity_domain;
        self
    }

    fn suite_subject(&self, subject: &str) -> Option<String> {
        self.identity_domain
            .as_ref()
            .map(|domain| format!("{domain}|{subject}"))
    }
{% endif %}}

impl baukit_erasure::ProductErasure for PostgresProfileErasure {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
{% if context.platform %}        let suite_subject = self.suite_subject(subject);
        for entitled in std::iter::once(subject).chain(suite_subject.as_deref()) {
            baukit_suite::platform::PostgresEntitlementCache::forget_in_transaction(
                entitled, connection,
            )
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        }
{% endif %}        let owner = sync_owner_id(subject);
        sqlx::query("SELECT 1 FROM sync_revisions WHERE owner_id = $1 FOR UPDATE")
            .bind(owner)
            .execute(&mut *connection)
            .await?;
        sqlx::query("DELETE FROM items WHERE owner_id = $1")
            .bind(owner)
            .execute(&mut *connection)
            .await?;
        if let Some(revision) = retire_sync_cursors(&mut *connection, owner).await? {
            self.sync_trace.erased(owner, revision).await;
        }
        baukit_auth::browser_session::erase_subject_browser_sessions(&mut *connection, subject)
            .await?;
        baukit_data_subject::consent::erase_consents(&mut *connection, subject).await?;
        sqlx::query("DELETE FROM user_identities WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
{% if context.platform %}
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn further_subjects(
        &self,
        _work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        Ok(self.suite_subject(subject).into_iter().collect())
    }
{% endif %}}

/// Keeps the erased owner's counter and raises its purge horizon past every revision it handed
/// out, so a device still holding a cursor from before the erasure gets `resync_required`
/// instead of pulling nothing after the account comes back. Returns that revision, `None` for an
/// owner that never wrote.
async fn retire_sync_cursors(
    connection: &mut sqlx::PgConnection,
    owner: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH retired AS ( \
             UPDATE sync_revisions SET last_revision = last_revision + 1 \
             WHERE owner_id = $1 RETURNING owner_id, last_revision \
         ) \
         INSERT INTO sync_purge_horizons (owner_id, horizon_revision) \
         SELECT owner_id, last_revision FROM retired \
         ON CONFLICT (owner_id) DO UPDATE \
         SET horizon_revision = EXCLUDED.horizon_revision, updated_at = now() \
         RETURNING horizon_revision",
    )
    .bind(owner)
    .fetch_optional(connection)
    .await
}{% endif %}
