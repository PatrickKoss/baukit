{% if context.auth_enabled %}use std::{error::Error, sync::Arc};

use baukit_audit::{ActivityError, MemoryActivityLog};
use baukit_auth::{
    client_grant::ManageUrl,
    pending_action::{PendingAction, PendingActionError},
};
use baukit_data_subject::activity::{ActivityLabels, LabelSet, WantedLabels};
use baukit_test::{
    FakeIdentityAccountDeleter, InMemoryApiTokenStore, InMemoryClientGrantStore,
    InMemoryPendingActionStore, InMemorySelectableObjects,
};

{% endif %}use baukit_test::{SeededSecretRng, SimClock};

{% if context.auth_enabled %}use {{ context.app_crate }}_api::ActivityApi;
{% endif %}use {{ context.app_crate }}_api::ApiPorts;
{% if context.auth_enabled %}use {{ context.app_crate }}_api::CredentialApi;
use {{ context.app_crate }}_api::PendingActionApi;
{% endif %}use {{ context.app_crate }}_bin::InMemoryItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_bin::credential_api;
{% endif %}use {{ context.app_crate }}_ports::ItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}use {{ context.app_crate }}_services::ItemService;

/// In-memory repositories{% if context.auth_enabled %} and a fake identity deleter{% endif %} for API tests.
pub enum InMemoryPorts {}

/// Seed for the test clock and generators, so item ids repeat across runs.
pub const TEST_SEED: u64 = 7;

/// An item service on a simulated clock and a seeded generator.
pub fn sim_item_service<R: ItemRepository>(
    repository: std::sync::Arc<R>,
) -> ItemService<R, SimClock, SeededSecretRng> {
    ItemService::new(
        repository,
        SimClock::from_seed(TEST_SEED),
        SeededSecretRng::with_seed(TEST_SEED),
    )
}

impl ApiPorts for InMemoryPorts {
    type Items = InMemoryItemRepository;
    type Clock = SimClock;
    type SecretRng = SeededSecretRng;
{% if context.auth_enabled %}    type Users = InMemoryUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = baukit_data_subject::consent::InMemoryConsentStore;
    type ApiTokens = InMemoryApiTokenStore;
    type ClientGrants = InMemoryClientGrantStore;
    type SelectableObjects = InMemorySelectableObjects;
    type PendingActions = TestPendingActions;
    type Activity = MemoryActivityLog;
    type ActivityLabels = NoLabels;
{% endif %}}{% if context.auth_enabled %}

/// Consent over an in-memory store with the default policy.
pub fn test_consent() -> Result<
    baukit_data_subject::consent::ConsentService<
        baukit_data_subject::consent::InMemoryConsentStore,
    >,
    baukit_data_subject::consent::ConsentError,
> {
    Ok(baukit_data_subject::consent::ConsentService::new(
        baukit_data_subject::consent::InMemoryConsentStore::default(),
        {{ context.app_crate }}_bin::ConsentConfig::default().policy()?,
    ))
}

pub type TestCredentials =
    CredentialApi<InMemoryApiTokenStore, InMemoryClientGrantStore, InMemorySelectableObjects>;

/// API tokens and client grants over in-memory stores.
pub fn test_credentials() -> Result<TestCredentials, Box<dyn Error>> {
    credential_api(
        InMemoryApiTokenStore::new(),
        InMemoryClientGrantStore::new(),
        InMemorySelectableObjects::new(),
    )
}

/// Pending actions in memory. An approval changes nothing but the action.
pub type TestPendingActions =
    InMemoryPendingActionStore<fn(&PendingAction) -> Result<(), PendingActionError>>;

/// Pending actions over an in-memory store.
pub fn test_pending_actions() -> Result<PendingActionApi<TestPendingActions>, Box<dyn Error>> {
    Ok(PendingActionApi {
        store: Arc::new(InMemoryPendingActionStore::new(|_| Ok(()))),
        manage_url: ManageUrl::new("https://app.example/settings/permissions")?,
    })
}

/// Names nothing, so every entry of a feed shows its ids only.
#[derive(Clone, Copy, Debug)]
pub struct NoLabels;

impl ActivityLabels for NoLabels {
    async fn labels(
        &self,
        _owner: uuid::Uuid,
        _wanted: &WantedLabels,
    ) -> Result<LabelSet, ActivityError> {
        Ok(LabelSet::default())
    }
}

/// An empty activity feed in memory.
pub fn test_activity() -> ActivityApi<MemoryActivityLog, NoLabels> {
    ActivityApi {
        log: MemoryActivityLog::new(),
        labels: NoLabels,
    }
}{% endif %}
