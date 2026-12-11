{% if context.auth_enabled %}use std::sync::Arc;

use baukit_test::FakeIdentityAccountDeleter;
{% endif %}use uuid::Uuid;

use {{ context.app_crate }}_api::ApiPorts;
{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}
/// Repositories that fail every call, for forcing a 5xx on each route.
pub enum FailingPorts {}

impl ApiPorts for FailingPorts {
    type Items = FailingItemRepository;
    type Clock = baukit_test::SimClock;
    type SecretRng = baukit_test::SeededSecretRng;
{% if context.auth_enabled %}    type Users = FailingUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = FailingConsentStore;
{% endif %}}

fn outage() -> RepositoryError {
    RepositoryError::unavailable(std::io::Error::other("forced outage in the test wiring"))
}

/// An item store that fails every call, so each item route answers 5xx without a test-only route.
#[derive(Clone, Copy, Debug, Default)]
pub struct FailingItemRepository;

impl ItemRepository for FailingItemRepository {
    async fn list(&self, _owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
        Err(outage())
    }

    async fn get(&self, _owner_id: &str, _id: Uuid) -> Result<Option<Item>, RepositoryError> {
        Err(outage())
    }

    async fn create(&self, _item: Item) -> Result<Item, RepositoryError> {
        Err(outage())
    }

    async fn update(&self, _item: Item) -> Result<Option<Item>, RepositoryError> {
        Err(outage())
    }

    async fn delete(&self, _owner_id: &str, _id: Uuid) -> Result<bool, RepositoryError> {
        Err(outage())
    }

    async fn pull(
        &self,
        _owner_id: &str,
        _pull: ItemPull,
    ) -> Result<ItemPullPage, RepositoryError> {
        Err(outage())
    }

    async fn ready(&self) -> Result<(), RepositoryError> {
        Err(outage())
    }
}{% if context.auth_enabled %}

/// A user store that fails every call, so the profile routes answer 5xx.
#[derive(Clone, Copy, Debug, Default)]
pub struct FailingUserRepository;

impl UserRepository for FailingUserRepository {
    async fn resolve_subject(
        &self,
        _subject: String,
        _authenticated_at: Option<jiff::Timestamp>,
    ) -> Result<InternalUser, RepositoryError> {
        Err(outage())
    }
}

/// A consent store that fails every call, so the consent routes answer 5xx.
#[derive(Clone, Copy, Debug, Default)]
pub struct FailingConsentStore;

impl baukit_data_subject::consent::ConsentStore for FailingConsentStore {
    async fn record(
        &self,
        _account: &str,
        _changes: &[baukit_data_subject::consent::ConsentChange],
        _at: jiff::Timestamp,
    ) -> Result<usize, baukit_data_subject::consent::ConsentError> {
        Err(consent_outage())
    }

    async fn history(
        &self,
        _account: &str,
    ) -> Result<
        Vec<baukit_data_subject::consent::ConsentRecord>,
        baukit_data_subject::consent::ConsentError,
    > {
        Err(consent_outage())
    }
}

fn consent_outage() -> baukit_data_subject::consent::ConsentError {
    baukit_data_subject::consent::ConsentError::Store(Box::new(std::io::Error::other(
        "forced outage in the test wiring",
    )))
}{% endif %}
