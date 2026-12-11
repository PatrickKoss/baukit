{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}use std::future::Future;

{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;

use thiserror::Error;
use uuid::Uuid;

/// Time and randomness. Services read them only through these ports, so tests can pass
/// `baukit_test::SimClock` and seeded generators; the bin crate passes the system ones.
pub use baukit_core::clock::Clock;
pub use baukit_core::rng::{Rng, SecretRng, SecretRngError};

/// Item storage. Every read and write is scoped to the owner, so one owner never sees another's items.
pub trait ItemRepository: Send + Sync + 'static {
    fn list<'a>(
        &'a self,
        owner_id: &'a str,
    ) -> impl Future<Output = Result<Vec<Item>, RepositoryError>> + Send + 'a;
    fn get<'a>(
        &'a self,
        owner_id: &'a str,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<Item>, RepositoryError>> + Send + 'a;
    fn create(&self, item: Item)
    -> impl Future<Output = Result<Item, RepositoryError>> + Send + '_;
    fn update(
        &self,
        item: Item,
    ) -> impl Future<Output = Result<Option<Item>, RepositoryError>> + Send + '_;
    fn delete<'a>(
        &'a self,
        owner_id: &'a str,
        id: Uuid,
    ) -> impl Future<Output = Result<bool, RepositoryError>> + Send + 'a;
    /// The owner's item changes after the pull's cursor, deleted items included.
    fn pull<'a>(
        &'a self,
        owner_id: &'a str,
        pull: ItemPull,
    ) -> impl Future<Output = Result<ItemPullPage, RepositoryError>> + Send + 'a;
    fn ready(&self) -> impl Future<Output = Result<(), RepositoryError>> + Send + '_;
}

{% if context.auth_enabled %}pub trait UserRepository: Send + Sync + 'static {
    fn resolve_subject(
        &self,
        subject: String,
        authenticated_at: Option<jiff::Timestamp>,
    ) -> impl Future<Output = Result<InternalUser, RepositoryError>> + Send + '_;
}

{% endif %}#[derive(Debug, Error)]
pub enum RepositoryError {
{% if context.auth_enabled %}    #[error("profile erased")]
    ProfileErased,
{% endif %}    #[error("item already exists")]
    Conflict,
    /// The cursor is below the owner's purge horizon or above its counter; pull again from zero.
    #[error("sync cursor needs a resync")]
    ResyncRequired { horizon_revision: i64 },
    #[error("sync cursor is negative")]
    InvalidCursor,
    #[error("repository unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl RepositoryError {
    pub fn unavailable(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Unavailable(Box::new(error))
    }
}
