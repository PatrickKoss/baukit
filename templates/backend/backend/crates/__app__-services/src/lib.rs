{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}use std::sync::Arc;

use thiserror::Error;
use uuid::Uuid;

use {{ context.app_crate }}_domain::DomainError;
{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}
pub struct ItemService<R> {
    repository: Arc<R>,
}

impl<R> Clone for ItemService<R> {
    fn clone(&self) -> Self {
        Self {
            repository: Arc::clone(&self.repository),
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

{% endif %}impl<R: ItemRepository> ItemService<R> {
    pub fn new(repository: Arc<R>) -> Self {
        Self { repository }
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn list(&self, owner_id: &str) -> Result<Vec<Item>, ServiceError> {
        self.repository.list(owner_id).await.map_err(Into::into)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn get(&self, owner_id: &str, id: Uuid) -> Result<Item, ServiceError> {
        self.repository
            .get(owner_id, id)
            .await?
            .ok_or(ServiceError::NotFound)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn create(&self, owner_id: &str, name: String) -> Result<Item, ServiceError> {
        let item = Item::new(Uuid::now_v7(), owner_id, name)?;
        self.repository.create(item).await.map_err(Into::into)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn update(
        &self,
        owner_id: &str,
        id: Uuid,
        name: String,
    ) -> Result<Item, ServiceError> {
        let item = Item::new(id, owner_id, name)?;
        self.repository
            .update(item)
            .await?
            .ok_or(ServiceError::NotFound)
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn delete(&self, owner_id: &str, id: Uuid) -> Result<(), ServiceError> {
        if self.repository.delete(owner_id, id).await? {
            Ok(())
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
}
