{% if context.auth_enabled %}use std::error::Error;
{% endif %}use std::{sync::Arc, time::Instant};

{% if context.auth_enabled %}use baukit_audit::MemoryActivityLog;
use baukit_auth::{
    access::{Caller, Selection},
    client_grant::ManageUrl,
};
{% endif %}use baukit_core::{
    clock::SystemClock,
    rng::{OsSecretRng, SecretRngError},
};
{% if context.auth_enabled %}use baukit_data_subject::consent::{ConsentError, ConsentService, InMemoryConsentStore};
use baukit_test::{
    FakeIdentityAccountDeleter, InMemoryApiTokenStore, InMemoryClientGrantStore,
    InMemorySelectableObjects, SeededSecretRng, SimClock,
};
{% else %}use baukit_test::{SeededSecretRng, SimClock};
{% endif %}use jiff::Timestamp;
use uuid::Uuid;

{% if context.auth_enabled %}pub use super::account_ports::{
    TestActivityLabels, TestActivityLog, TestApiTokens, TestAuditEvents, TestClientGrants,
    TestConsent, TestPendingActions, TestSelectableObjects, TestUsers, in_memory_actions,
};
{% endif %}use super::failing::FailingItemRepository;

{% if context.auth_enabled %}use {{ context.app_crate }}_api::ActivityApi;
{% endif %}use {{ context.app_crate }}_api::ApiItemService;
use {{ context.app_crate }}_api::ApiPorts;
{% if context.auth_enabled %}use {{ context.app_crate }}_api::CredentialApi;
use {{ context.app_crate }}_api::PendingActionApi;
{% endif %}use {{ context.app_crate }}_bin::InMemoryItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_bin::credential_api;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
use {{ context.app_crate }}_ports::Clock;
use {{ context.app_crate }}_ports::ItemRepository;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_ports::SecretRng;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}use {{ context.app_crate }}_services::ItemService;
{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
/// The adapters of every router in this test program. The compiler checks all routes again for each
/// type that implements [`ApiPorts`], so a new fake is a variant of the port's enum and not a second
/// port set.
pub enum TestPorts {}

impl ApiPorts for TestPorts {
    type Items = TestItems;
    type Clock = TestClock;
    type SecretRng = TestSecretRng;
{% if context.auth_enabled %}    type Users = TestUsers;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = TestAuditEvents;
    type Consent = TestConsent;
    type ApiTokens = TestApiTokens;
    type ClientGrants = TestClientGrants;
    type SelectableObjects = TestSelectableObjects;
    type PendingActions = TestPendingActions;
    type Activity = TestActivityLog;
    type ActivityLabels = TestActivityLabels;
{% endif %}}

pub enum TestItems {
    InMemory(InMemoryItemRepository),
    Postgres(PostgresItemRepository),
    Failing(FailingItemRepository),
}

impl ItemRepository for TestItems {
{% if context.auth_enabled %}    async fn list(
        &self,
        owner_id: &str,
        selection: Selection<'_>,
    ) -> Result<Vec<Item>, RepositoryError> {
{% else %}    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
{% endif %}        match self {
            Self::InMemory(items) => items.list(owner_id{% if context.auth_enabled %}, selection{% endif %}).await,
            Self::Postgres(items) => items.list(owner_id{% if context.auth_enabled %}, selection{% endif %}).await,
            Self::Failing(items) => items.list(owner_id{% if context.auth_enabled %}, selection{% endif %}).await,
        }
    }

{% if context.auth_enabled %}    async fn get(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<Item>, RepositoryError> {
{% else %}    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
{% endif %}        match self {
            Self::InMemory(items) => items.get(owner_id, id{% if context.auth_enabled %}, selection{% endif %}).await,
            Self::Postgres(items) => items.get(owner_id, id{% if context.auth_enabled %}, selection{% endif %}).await,
            Self::Failing(items) => items.get(owner_id, id{% if context.auth_enabled %}, selection{% endif %}).await,
        }
    }

{% if context.auth_enabled %}    async fn revision(
        &self,
        owner_id: &str,
        id: Uuid,
        selection: Selection<'_>,
    ) -> Result<Option<i64>, RepositoryError> {
        match self {
            Self::InMemory(items) => items.revision(owner_id, id, selection).await,
            Self::Postgres(items) => items.revision(owner_id, id, selection).await,
            Self::Failing(items) => items.revision(owner_id, id, selection).await,
        }
    }

    async fn create(&self, caller: &Caller, item: Item) -> Result<Item, RepositoryError> {
        match self {
            Self::InMemory(items) => items.create(caller, item).await,
            Self::Postgres(items) => items.create(caller, item).await,
            Self::Failing(items) => items.create(caller, item).await,
        }
    }

    async fn update(&self, caller: &Caller, item: Item) -> Result<Option<Item>, RepositoryError> {
        match self {
            Self::InMemory(items) => items.update(caller, item).await,
            Self::Postgres(items) => items.update(caller, item).await,
            Self::Failing(items) => items.update(caller, item).await,
        }
    }

    async fn delete(
        &self,
        caller: &Caller,
        owner_id: &str,
        id: Uuid,
    ) -> Result<bool, RepositoryError> {
        match self {
            Self::InMemory(items) => items.delete(caller, owner_id, id).await,
            Self::Postgres(items) => items.delete(caller, owner_id, id).await,
            Self::Failing(items) => items.delete(caller, owner_id, id).await,
        }
    }
{% else %}    async fn create(&self, item: Item) -> Result<Item, RepositoryError> {
        match self {
            Self::InMemory(items) => items.create(item).await,
            Self::Postgres(items) => items.create(item).await,
            Self::Failing(items) => items.create(item).await,
        }
    }

    async fn update(&self, item: Item) -> Result<Option<Item>, RepositoryError> {
        match self {
            Self::InMemory(items) => items.update(item).await,
            Self::Postgres(items) => items.update(item).await,
            Self::Failing(items) => items.update(item).await,
        }
    }

    async fn delete(&self, owner_id: &str, id: Uuid) -> Result<bool, RepositoryError> {
        match self {
            Self::InMemory(items) => items.delete(owner_id, id).await,
            Self::Postgres(items) => items.delete(owner_id, id).await,
            Self::Failing(items) => items.delete(owner_id, id).await,
        }
    }
{% endif %}
    async fn pull(&self, owner_id: &str, pull: ItemPull) -> Result<ItemPullPage, RepositoryError> {
        match self {
            Self::InMemory(items) => items.pull(owner_id, pull).await,
            Self::Postgres(items) => items.pull(owner_id, pull).await,
            Self::Failing(items) => items.pull(owner_id, pull).await,
        }
    }

    async fn ready(&self) -> Result<(), RepositoryError> {
        match self {
            Self::InMemory(items) => items.ready().await,
            Self::Postgres(items) => items.ready().await,
            Self::Failing(items) => items.ready().await,
        }
    }
}

pub enum TestClock {
    Sim(SimClock),
    System(SystemClock),
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        match self {
            Self::Sim(clock) => clock.now(),
            Self::System(clock) => clock.now(),
        }
    }

    fn instant(&self) -> Instant {
        match self {
            Self::Sim(clock) => clock.instant(),
            Self::System(clock) => clock.instant(),
        }
    }
}

pub enum TestSecretRng {
    Seeded(SeededSecretRng),
    Os(OsSecretRng),
}

impl SecretRng for TestSecretRng {
    fn fill_secret(&self, dest: &mut [u8]) -> Result<(), SecretRngError> {
        match self {
            Self::Seeded(rng) => rng.fill_secret(dest),
            Self::Os(rng) => rng.fill_secret(dest),
        }
    }
}

/// Seed for the test clock and generators, so item ids repeat across runs.
pub const TEST_SEED: u64 = 7;

/// An item service on a simulated clock and a seeded generator.
pub fn sim_item_service(items: TestItems) -> ApiItemService<TestPorts> {
    ItemService::new(
        Arc::new(items),
        TestClock::Sim(SimClock::from_seed(TEST_SEED)),
        TestSecretRng::Seeded(SeededSecretRng::with_seed(TEST_SEED)),
    )
}

/// An item service over an empty in-memory repository.
pub fn test_items() -> ApiItemService<TestPorts> {
    sim_item_service(TestItems::InMemory(InMemoryItemRepository::new()))
}

/// An item service over PostgreSQL, on the clock and the generator of the binary.
pub fn postgres_items(pool: sqlx::PgPool) -> ApiItemService<TestPorts> {
    ItemService::new(
        Arc::new(TestItems::Postgres(PostgresItemRepository::new(pool))),
        TestClock::System(SystemClock),
        TestSecretRng::Os(OsSecretRng),
    )
}{% if context.auth_enabled %}

/// Accounts over an empty in-memory repository.
pub fn test_users() -> UserService<TestUsers> {
    UserService::new(Arc::new(TestUsers::InMemory(InMemoryUserRepository::new())))
}

/// Consent over an in-memory store with the default policy.
pub fn test_consent() -> Result<ConsentService<TestConsent>, ConsentError> {
    Ok(ConsentService::new(
        TestConsent::InMemory(InMemoryConsentStore::default()),
        {{ context.app_crate }}_bin::ConsentConfig::default().policy()?,
    ))
}

pub type TestCredentials = CredentialApi<TestApiTokens, TestClientGrants, TestSelectableObjects>;

/// API tokens and client grants over in-memory stores.
pub fn test_credentials() -> Result<TestCredentials, Box<dyn Error>> {
    credential_api(
        TestApiTokens::InMemory(InMemoryApiTokenStore::new()),
        TestClientGrants::InMemory(InMemoryClientGrantStore::new()),
        TestSelectableObjects::InMemory(InMemorySelectableObjects::new()),
    )
}

/// Pending actions over an in-memory store.
pub fn test_pending_actions() -> Result<PendingActionApi<TestPendingActions>, Box<dyn Error>> {
    pending_actions_over(TestPendingActions::InMemory(in_memory_actions()))
}

/// Pending actions over `store`, with a settings page of the test.
pub fn pending_actions_over(
    store: TestPendingActions,
) -> Result<PendingActionApi<TestPendingActions>, Box<dyn Error>> {
    Ok(PendingActionApi {
        store: Arc::new(store),
        manage_url: ManageUrl::new("https://app.example/settings/permissions")?,
    })
}

/// An empty activity feed in memory.
pub fn test_activity() -> ActivityApi<TestActivityLog, TestActivityLabels> {
    ActivityApi {
        log: TestActivityLog::InMemory(MemoryActivityLog::new()),
        labels: TestActivityLabels::None,
    }
}{% endif %}
