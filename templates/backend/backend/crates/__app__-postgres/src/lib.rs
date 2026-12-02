{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}mod fenced;

{% if context.worker %}use baukit_jobs::{JobTrace, NewJob, PostgresJobStore};

{% endif %}use sqlx::{PgPool, Postgres, pool::PoolConnection};
use uuid::Uuid;

{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
use {{ context.app_crate }}_domain::Item;
{% else %}use {{ context.app_crate }}_domain::Item;
{% endif %}
{% if context.worker %}use {{ context.app_crate }}_domain::ITEM_CREATED_JOB_TYPE;
use {{ context.app_crate }}_domain::ItemCreatedJob;
{% endif %}use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}
#[derive(Clone)]
pub struct PostgresItemRepository {
    pool: PgPool,
{% if context.worker %}    job_trace: JobTrace,
{% endif %}}

impl PostgresItemRepository {
    pub fn new(pool: PgPool) -> Self {
{% if context.worker %}        Self {
            pool,
            job_trace: JobTrace::disabled(),
        }
{% else %}        Self { pool }
{% endif %}    }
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

type ItemRow = (Uuid, String, String);

fn item_from_row((id, owner_id, name): ItemRow) -> Item {
    Item { id, owner_id, name }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .as_deref()
        == Some("23505")
}

impl ItemRepository for PostgresItemRepository {
    #[tracing::instrument(skip_all, err)]
    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "SELECT id, owner_id, name FROM items WHERE owner_id = $1 ORDER BY created_at, id",
        )
        .bind(owner_id)
        .fetch_all(&mut *connection)
        .await
        .map(|rows| rows.into_iter().map(item_from_row).collect())
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err)]
    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "SELECT id, owner_id, name FROM items WHERE owner_id = $1 AND id = $2",
        )
        .bind(owner_id)
        .bind(id)
        .fetch_optional(&mut *connection)
        .await
        .map(|row| row.map(item_from_row))
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err)]
    async fn create(&self, item: Item) -> Result<Item, RepositoryError> {
{% if context.worker %}        let mut transaction = fenced::begin_write(&self.pool).await?;
        let created = sqlx::query_as::<_, ItemRow>(
            "INSERT INTO items (id, owner_id, name) VALUES ($1, $2, $3) \
             RETURNING id, owner_id, name",
        )
        .bind(item.id)
        .bind(&item.owner_id)
        .bind(&item.name)
        .fetch_one(&mut *transaction)
        .await
        .map(item_from_row)
        .map_err(|error| {
            if is_unique_violation(&error) {
                RepositoryError::Conflict
            } else {
                RepositoryError::unavailable(error)
            }
        })?;
        let payload = serde_json::to_value(ItemCreatedJob {
            item_id: created.id,
        })
        .map_err(RepositoryError::unavailable)?;
        PostgresJobStore::new(self.pool.clone())
            .with_trace(&self.job_trace)
            .enqueue_in_transaction(
                &mut transaction,
                NewJob::new(ITEM_CREATED_JOB_TYPE, payload, 3)
                    .idempotency_key(format!("item-created:{}", created.id)),
            )
            .await
            .map_err(RepositoryError::unavailable)?;
        transaction
            .commit()
            .await
            .map_err(RepositoryError::unavailable)?;
        Ok(created)
{% else %}        let mut transaction = fenced::begin_write(&self.pool).await?;
        let created = sqlx::query_as::<_, ItemRow>(
            "INSERT INTO items (id, owner_id, name) VALUES ($1, $2, $3) \
             RETURNING id, owner_id, name",
        )
        .bind(item.id)
        .bind(item.owner_id)
        .bind(item.name)
        .fetch_one(&mut *transaction)
        .await
        .map(item_from_row)
        .map_err(|error| {
            if is_unique_violation(&error) {
                RepositoryError::Conflict
            } else {
                RepositoryError::unavailable(error)
            }
        })?;
        transaction
            .commit()
            .await
            .map_err(RepositoryError::unavailable)?;
        Ok(created)
{% endif %}    }

    #[tracing::instrument(skip_all, err)]
    async fn update(&self, item: Item) -> Result<Option<Item>, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query_as::<_, ItemRow>(
            "UPDATE items SET name = $3 WHERE owner_id = $1 AND id = $2 \
             RETURNING id, owner_id, name",
        )
        .bind(item.owner_id)
        .bind(item.id)
        .bind(item.name)
        .fetch_optional(&mut *connection)
        .await
        .map(|row| row.map(item_from_row))
        .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err)]
    async fn delete(&self, owner_id: &str, id: Uuid) -> Result<bool, RepositoryError> {
        let mut connection = self.connection().await?;
        sqlx::query("DELETE FROM items WHERE owner_id = $1 AND id = $2")
            .bind(owner_id)
            .bind(id)
            .execute(&mut *connection)
            .await
            .map(|result| result.rows_affected() == 1)
            .map_err(RepositoryError::unavailable)
    }

    #[tracing::instrument(skip_all, err)]
    async fn ready(&self) -> Result<(), RepositoryError> {
        self.connection().await.map(|_| ())
    }
}{% if context.auth_enabled %}

impl UserRepository for PostgresUserRepository {
    #[tracing::instrument(skip_all, err)]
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

pub struct PostgresProfileErasure;

impl baukit_erasure::ProductErasure for PostgresProfileErasure {
    #[tracing::instrument(skip_all, err)]
    async fn erase(
        &self,
        connection: &mut sqlx::PgConnection,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
{% if context.platform %}        baukit_suite::platform::PostgresEntitlementCache::forget_in_transaction(
            subject, connection,
        )
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
{% endif %}        sqlx::query("DELETE FROM items WHERE owner_id = $1")
            .bind(subject)
            .execute(&mut *connection)
            .await?;
        baukit_auth::browser_session::erase_subject_browser_sessions(&mut *connection, subject)
            .await?;
        baukit_data_subject::consent::erase_consents(&mut *connection, subject).await?;
        sqlx::query("DELETE FROM user_identities WHERE subject = $1")
            .bind(subject)
            .execute(connection)
            .await?;
        Ok(())
    }
}{% endif %}
