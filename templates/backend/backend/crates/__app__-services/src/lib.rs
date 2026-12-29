{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}use std::sync::Arc;

{% if context.auth_enabled %}use baukit_auth::access::{Caller, Selection};
{% endif %}use baukit_trace::always;
use thiserror::Error;
use uuid::Uuid;

use {{ context.app_crate }}_domain::DomainError;
{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_ports::Clock;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_ports::SecretRng;
use {{ context.app_crate }}_ports::SecretRngError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}
/// Random bytes in a UUIDv7 after its 48-bit millisecond timestamp.
const ITEM_ID_RANDOM_BYTES: usize = 10;

pub struct ItemService<R, C, S> {
    repository: Arc<R>,
    clock: Arc<C>,
    secret_rng: Arc<S>,
}

impl<R, C, S> Clone for ItemService<R, C, S> {
    fn clone(&self) -> Self {
        Self {
            repository: Arc::clone(&self.repository),
            clock: Arc::clone(&self.clock),
            secret_rng: Arc::clone(&self.secret_rng),
        }
    }
}

{% if context.auth_enabled %}pub struct UserService<R> {
    repository: Arc<R>,
}

impl<R> Clone for UserService<R> {
    fn clone(&self) -> Self {
        Self {
            repository: Arc::clone(&self.repository),
        }
    }
}

impl<R: UserRepository> UserService<R> {
    pub fn new(repository: Arc<R>) -> Self {
        Self { repository }
    }

    pub const fn repository(&self) -> &Arc<R> {
        &self.repository
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn resolve_subject(
        &self,
        subject: &str,
        authenticated_at: Option<jiff::Timestamp>,
    ) -> Result<InternalUser, ServiceError> {
        self.repository
            .resolve_subject(subject.to_owned(), authenticated_at)
            .await
            .map_err(Into::into)
    }
}

{% endif %}impl<R: ItemRepository, C: Clock, S: SecretRng> ItemService<R, C, S> {
    pub fn new(repository: Arc<R>, clock: C, secret_rng: S) -> Self {
        Self {
            repository,
            clock: Arc::new(clock),
            secret_rng: Arc::new(secret_rng),
        }
    }

    /// A UUIDv7 from the service clock and secret generator, so a test with a seeded
    /// clock and generator gets the same ids on every run.
    fn new_item_id(&self) -> Result<Uuid, ServiceError> {
        let millis =
            u64::try_from(self.clock.now().as_millisecond()).map_err(|_| ServiceError::Clock)?;
        let mut random = [0_u8; ITEM_ID_RANDOM_BYTES];
        self.secret_rng.fill_secret(&mut random)?;
        Ok(uuid::Builder::from_unix_timestamp_millis(millis, &random).into_uuid())
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    pub async fn list(
        &self,
        owner_id: &str,
        selection: Selection<'_>,
    ) -> Result<Vec<Item>, ServiceError> {
        self.repository
            .list(owner_id, selection)
            .await
            .map_err(Into::into)
{% else %}    pub async fn list(&self, owner_id: &str) -> Result<Vec<Item>, ServiceError> {
        self.repository.list(owner_id).await.map_err(Into::into)
{% endif %}    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    pub async fn get(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Item, ServiceError> {
{% else %}    pub async fn get(&self, owner_id: &str, id: Uuid) -> Result<Item, ServiceError> {
{% endif %}        let item = self
            .repository
            .get(owner_id, id{% if context.auth_enabled %}, selection{% endif %})
            .await?
            .ok_or(ServiceError::NotFound)?;
        always!(item.owner_id == owner_id, "items.get.owner_scoped");
        Ok(item)
    }

{% if context.auth_enabled %}    /// The revision of an item that exists.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn revision(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<i64, ServiceError> {
        self.repository
            .revision(owner_id, id, selection)
            .await?
            .ok_or(ServiceError::NotFound)
    }

{% endif %}    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    pub async fn create(
        &self,
        caller: &Caller,
        owner_id: &str,
        name: String,
    ) -> Result<Item, ServiceError> {
        let item = Item::new(self.new_item_id()?, owner_id, name)?;
        self.repository
            .create(caller, item)
            .await
            .map_err(Into::into)
{% else %}    pub async fn create(&self, owner_id: &str, name: String) -> Result<Item, ServiceError> {
        let item = Item::new(self.new_item_id()?, owner_id, name)?;
        self.repository.create(item).await.map_err(Into::into)
{% endif %}    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn update(
        &self,
{% if context.auth_enabled %}        caller: &Caller,
{% endif %}        owner_id: &str,
        id: Uuid,
        name: String,
    ) -> Result<Item, ServiceError> {
        let item = Item::new(id, owner_id, name)?;
        self.repository
            .update({% if context.auth_enabled %}caller, {% endif %}item)
            .await?
            .ok_or(ServiceError::NotFound)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
{% if context.auth_enabled %}    pub async fn delete(
        &self,
        caller: &Caller,
        owner_id: &str,
        id: Uuid,
    ) -> Result<(), ServiceError> {
        if self.repository.delete(caller, owner_id, id).await? {
{% else %}    pub async fn delete(&self, owner_id: &str, id: Uuid) -> Result<(), ServiceError> {
        if self.repository.delete(owner_id, id).await? {
{% endif %}            Ok(())
        } else {
            Err(ServiceError::NotFound)
        }
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn pull(&self, owner_id: &str, pull: ItemPull) -> Result<ItemPullPage, ServiceError> {
        self.repository
            .pull(owner_id, pull)
            .await
            .map_err(Into::into)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn ready(&self) -> Result<(), ServiceError> {
        self.repository.ready().await.map_err(Into::into)
    }
}

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("item not found")]
    NotFound,
    #[error(transparent)]
    Invalid(#[from] DomainError),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
    #[error("the clock is before 1970")]
    Clock,
    #[error(transparent)]
    Random(#[from] SecretRngError),
}
