{% if context.auth_enabled %}use std::error::Error;

use baukit_auth::{
    ApiTokenAuditAccount, ApiTokenStoreError, Principal,
    access::{Caller, Selection},
    client_grant::{ClientGrantStoreError, GrantOwner, GrantOwnerError},
    pending_action::PendingActionStoreError,
};
use baukit_test::{InMemoryApiTokenStore, InMemoryClientGrantStore, InMemorySelectableObjects};
{% endif %}use uuid::Uuid;

{% if context.auth_enabled %}use super::ports::{
    TestActivityLabels, TestActivityLog, TestApiTokens, TestClientGrants, TestCredentials,
    TestPendingActions, TestSelectableObjects, in_memory_actions, pending_actions_over,
};
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_api::ActivityApi;
use {{ context.app_crate }}_api::PendingActionApi;
use {{ context.app_crate }}_bin::credential_api;
use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
{% endif %}
fn outage() -> RepositoryError {
    RepositoryError::unavailable(std::io::Error::other("forced outage in the test wiring"))
}

/// An item store that fails every call, so each item route answers 5xx without a test-only route.
#[derive(Clone, Copy, Debug, Default)]
pub struct FailingItemRepository;

impl ItemRepository for FailingItemRepository {
{% if context.auth_enabled %}    async fn list(
        &self,
        _owner_id: &str,
        _selection: Selection<'_>,
    ) -> Result<Vec<Item>, RepositoryError> {
{% else %}    async fn list(&self, _owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
{% endif %}        Err(outage())
    }

{% if context.auth_enabled %}    async fn get(
        &self,
        _owner_id: &str,
        _id: Uuid,
        _selection: Selection<'_>,
    ) -> Result<Option<Item>, RepositoryError> {
{% else %}    async fn get(&self, _owner_id: &str, _id: Uuid) -> Result<Option<Item>, RepositoryError> {
{% endif %}        Err(outage())
    }

{% if context.auth_enabled %}    async fn revision(
        &self,
        _owner_id: &str,
        _id: Uuid,
        _selection: Selection<'_>,
    ) -> Result<Option<i64>, RepositoryError> {
        Err(outage())
    }

{% endif %}    async fn create({% if context.auth_enabled %}&self, _caller: &Caller, _item: Item{% else %}&self, _item: Item{% endif %}) -> Result<Item, RepositoryError> {
        Err(outage())
    }

    async fn update({% if context.auth_enabled %}&self, _caller: &Caller, _item: Item{% else %}&self, _item: Item{% endif %}) -> Result<Option<Item>, RepositoryError> {
        Err(outage())
    }

    async fn delete({% if context.auth_enabled %}
        &self,
        _caller: &Caller,
        _owner_id: &str,
        _id: Uuid,
    {% else %}&self, _owner_id: &str, _id: Uuid{% endif %}) -> Result<bool, RepositoryError> {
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

impl GrantOwner for FailingUserRepository {
    async fn owner_of(&self, _principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        Err(GrantOwnerError::new(outage()))
    }
}

impl ApiTokenAuditAccount for FailingUserRepository {
    async fn subject_of(&self, _owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        Err(ApiTokenStoreError::internal("the store is down"))
    }
}

/// API tokens and client grants over stores that fail every call.
pub fn failing_credentials() -> Result<TestCredentials, Box<dyn Error>> {
    let tokens = InMemoryApiTokenStore::new();
    tokens.fail_with(ApiTokenStoreError::internal("the store is down"));
    let grants = InMemoryClientGrantStore::new();
    grants.fail_with(ClientGrantStoreError::new("the store is down"));
    let objects = InMemorySelectableObjects::new();
    objects.fail_with("the store is down");
    credential_api(
        TestApiTokens::InMemory(tokens),
        TestClientGrants::InMemory(grants),
        TestSelectableObjects::InMemory(objects),
    )
}

/// An activity feed over a log that fails every call.
pub fn failing_activity() -> ActivityApi<TestActivityLog, TestActivityLabels> {
    ActivityApi {
        log: TestActivityLog::Failing,
        labels: TestActivityLabels::None,
    }
}

/// Pending actions over a store that fails every call.
pub fn failing_pending_actions() -> Result<PendingActionApi<TestPendingActions>, Box<dyn Error>> {
    let store = in_memory_actions();
    store.fail_with(PendingActionStoreError::new("the store is down"));
    pending_actions_over(TestPendingActions::InMemory(store))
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
