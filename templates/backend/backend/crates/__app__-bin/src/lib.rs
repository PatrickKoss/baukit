{% if context.auth_enabled %}use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
{% if context.worker %}    time::Duration,
{% endif %}};
{% elif context.worker %}use std::time::Duration;
{% endif %}{% if context.auth_enabled or context.worker %}
{% endif %}use axum::Router;
use baukit_config::{Validate{% if context.auth_enabled or context.worker %}, ValidationError{% endif %}, ValidationErrors};
{% if context.auth_enabled %}use baukit_erasure::IdentityAccountDeleter;
{% endif %}{% if context.worker %}use baukit_jobs::{JobHandler, JobTrace, StoreError, WorkerConfig, WorkerRunner};
{% endif %}use baukit_ops::{
    OpsRouter, PrometheusHandle, ReadinessError, ReadinessRegistry, RegistrationError,
    ServiceIdentity, TrafficGate,
};
{% if context.worker %}use baukit_runtime::{DrainBudget, DrainBudgetError};
{% endif %}use baukit_sync::trace::{SyncTrace, SyncTraceError};

{% if context.auth_enabled %}use {{ context.app_crate }}_api::ActivityApi;
use {{ context.app_crate }}_domain::InternalUser;
{% endif %}{% if not context.auth_enabled and not context.platform %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;
{% endif %}use {{ context.app_crate }}_ports::Clock;
use {{ context.app_crate }}_ports::ItemRepository;
{% if context.auth_enabled or not context.platform %}use {{ context.app_crate }}_ports::RepositoryError;
{% endif %}use {{ context.app_crate }}_ports::SecretRng;
{% if context.auth_enabled %}use {{ context.app_crate }}_ports::UserRepository;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}
use {{ context.app_crate }}_services::ItemService;

use serde::{Deserialize, Serialize};
{% if context.auth_enabled or not context.platform %}use uuid::Uuid;
{% endif %}
mod compose;
mod config;
mod flags;
mod maintenance;
mod memory;
{% if context.platform %}pub mod platform;
{% endif %}mod probe;
mod rate_limits;
mod security_txt;
pub use compose::{
    ApiDependencies, ComposedApi, ProductApiDependencies, ProductApiState, ProductPorts,
    compose_api,
};

pub use config::config_loader;
pub use flags::{FlagsConfig, feature_flags};
pub use maintenance::{maintenance, purges};
pub use memory::InMemoryItemRepository;
pub use probe::{PROBE_READINESS_FLAG, probe_readiness};
pub use rate_limits::{RateLimits, {% if context.auth_enabled %}protect_routes, {% endif %}rate_limited};
pub use security_txt::{SECURITY_TXT_ROUTE, security_txt_router};

{% if context.auth_enabled %}mod activity;
mod browser_session;
mod consent;
mod credentials;
mod data_keys;
mod identity;
mod identity_readiness;
mod permissions;
pub use activity::{activity_action_list, activity_actions};
pub use browser_session::{
    BrowserSessionDependencies, BrowserSessionSettings, browser_session_router, end_background_work,
};
pub use consent::ConsentConfig;
pub use credentials::{
    ProductApiTokenStore, ProductClientGrantStore, ProductCredentials, ProductPendingActionStore,
    ProductSelectableObjects, credential_api, manage_url, product_credential_stores,
    product_credentials, product_pending_actions,
};
pub use data_keys::{
    BROWSER_SESSION_RING, BrowserSessionKeys, DataKeySettings, DataKeys,
    ROTATE_KEYS_REQUESTS_PER_PERIOD, browser_session_keys, erasure_hash_keys,
    mount_rotate_keys_route,
};
{% if context.mcp %}pub use identity::{auth_verifier, mcp_policy, mcp_verifier};
{% else %}pub use identity::auth_verifier;
{% endif %}pub use identity_readiness::{
    IDENTITY_PROVIDER_CHECK, IDENTITY_PROVIDER_PROBE, IDENTITY_PROVIDER_PROBE_INTERVAL,
    register_identity_provider_readiness,
};

pub use permissions::permission_list;

const PRODUCT: &str = "{{ context.app_name }}";
{% if context.auth_oidc and context.mobile %}const MOBILE_CLIENT: &str = "{{ context.mobile_client_id }}";
{% endif %}
{% endif %}#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ProductConfig {
    pub flags: FlagsConfig,
{% if context.auth_enabled %}    pub auth: AuthConfig,
    pub consent: ConsentConfig,
    pub data_keys: DataKeySettings,
{% if context.mcp %}    pub mcp: baukit_mcp::McpConfig,
{% endif %}{% endif %}{% if context.worker %}    pub worker: WorkerProductConfig,
{% endif %}{% if context.platform %}    pub platform: baukit_suite::platform::PlatformConfig,
    pub platform_hub: {{ context.app_crate }}_api::PlatformHubConfig,
{% endif %}}

impl Validate for ProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
{% if context.auth_enabled or context.worker or context.platform %}        let mut errors = Vec::new();
{% if context.auth_enabled %}        if let Err(auth) = self.auth.validate() {
            errors.extend(auth.into_errors());
        }
        errors.extend(self.consent.validation_error());
{% endif %}{% if context.worker %}        if let Err(worker) = self.worker.validate() {
            errors.extend(worker.into_errors());
        }
{% endif %}{% if context.platform %}        if let Err(platform) = self.platform.validate() {
            errors.extend(platform.into_errors());
        }
        if let Err(hub) = self.platform_hub.validate_for(&self.platform) {
            errors.extend(hub.into_errors());
        }
{% endif %}{% if context.mcp %}        if self.auth.provider != AuthProvider::Oidc
            && (self.mcp.introspection_client_id.is_some()
                || self.mcp.introspection_client_auth.is_some())
        {
            errors.push(ValidationError::new(
                "mcp.introspection_client_id",
                "Keycloak introspection requires the OIDC provider",
            ));
        }
        if self.mcp.enabled
            && self.auth.provider == AuthProvider::Clerk
            && self.mcp.oauth_client_ids.is_empty()
            && self
                .mcp
                .required_scopes
                .iter()
                .all(|scope| scope.trim().is_empty())
        {
            errors.push(ValidationError::new(
                "mcp.oauth_client_ids",
                "Clerk MCP requires dedicated OAuth client IDs or required_scopes for dynamically registered clients",
            ));
        }
        if self.mcp.enabled
            && let Err(error) = self.mcp.validate()
        {
            errors.push(ValidationError::new("mcp", error.to_string()));
        }
{% endif %}        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
{% else %}        Ok(())
{% endif %}    }
}

{% if context.auth_enabled %}#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AuthProvider {
    Oidc,
    Clerk,
    Workos,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AuthConfig {
    pub provider: AuthProvider,
    pub client_id: String,
    pub publishable_key: String,
    pub authorized_parties: Vec<String>,
    /// OIDC only: the client IDs of this product's own apps, whose tokens are the user's session. A
    /// token of any other client is an agent and needs a permission for each route. The client of
    /// an enabled browser session always counts.
    pub first_party_clients: Vec<String>,
    /// Clerk only: accept tokens without `azp`, which native apps send. A present `azp` must still be allowed.
    pub allow_missing_azp: bool,
    pub jwks_uri: Option<String>,
    pub issuer: String,
    pub audience: String,
    pub identity_admin_base_url: String,
    pub identity_admin_realm: String,
    /// Clerk and WorkOS only: the API key that deletes accounts.
    #[serde(skip_serializing)]
    pub identity_admin_client_secret: Option<baukit_config::LiveSecret>,
    /// OIDC only: how the backend client authenticates to Keycloak for account deletion.
    #[serde(skip_serializing)]
    pub identity_admin_client_auth: Option<baukit_auth::client_auth::ClientAuth>,
    pub browser_session: BrowserSessionSettings,
    /// The absolute `https` address of the page on which a person changes what an OAuth client may do.
    /// A refused client passes it on. Required outside the local environment. A product without a web
    /// app sets the link that opens its phone app on that page, for example
    /// `https://app.example/settings/permissions`, with a universal link on iOS and an app link on
    /// Android for that host. A custom scheme such as `app://` is refused.
    pub manage_url: Option<String>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            provider: AuthProvider::{{ "Oidc" if context.auth_oidc else "Clerk" if context.auth_clerk else "Workos" }},
            client_id: String::new(),
            publishable_key: String::new(),
            authorized_parties: {% if context.auth_clerk %}vec![{% for port in context.web_origin_ports %}"http://localhost:{{ port }}".into(){{ ", " if not loop.last }}{% endfor %}]{% else %}Vec::new(){% endif %},
            first_party_clients: {% if context.auth_oidc and (context.web or context.pwa or context.mobile) %}vec![{% if context.web or context.pwa %}format!("{PRODUCT}-web"){{ ", " if context.mobile }}{% endif %}{% if context.mobile %}MOBILE_CLIENT.into(){% endif %}]{% else %}Vec::new(){% endif %},
            allow_missing_azp: {{ "true" if context.mobile else "false" }},
            jwks_uri: None,
            issuer: {% if context.auth_oidc %}format!("http://localhost:{{ context.keycloak_host_port }}/realms/{PRODUCT}"),{% elif context.auth_workos %}"https://api.workos.com/".into(),{% else %}String::new(),{% endif %}
            audience: format!("{PRODUCT}-backend"),
            identity_admin_base_url: {% if context.auth_oidc %}"http://localhost:{{ context.keycloak_host_port }}"{% elif context.auth_clerk %}"https://api.clerk.com/v1"{% else %}"https://api.workos.com"{% endif %}.to_owned(),
            identity_admin_realm: PRODUCT.to_owned(),
            identity_admin_client_secret: None,
            identity_admin_client_auth: None,
            browser_session: BrowserSessionSettings::default(),
            manage_url: None,
        }
    }
}

impl Validate for AuthConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        if self.issuer.trim().is_empty() {
            errors.push(ValidationError::new("auth.issuer", "must not be empty"));
        }
        if self.provider == AuthProvider::Oidc && self.audience.trim().is_empty() {
            errors.push(ValidationError::new("auth.audience", "must not be empty"));
        }
        if self.provider == AuthProvider::Workos && self.client_id.trim().is_empty() {
            errors.push(ValidationError::new(
                "auth.client_id",
                "WorkOS requires its application client ID",
            ));
        }
        if let Err(browser_session) = self.browser_session.validate() {
            errors.extend(browser_session.into_errors());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
    }
}

{% endif %}{% if context.worker %}#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkerProductConfig {
    pub concurrency: usize,
    /// Bearer token for `POST /admin/jobs/requeue` on the operations listener.
    /// The route stays off while this is unset.
    #[serde(skip_serializing)]
    pub admin_token: Option<baukit_config::LiveSecret>,
    pub job_timeout_seconds: u64,
    pub poll_interval_milliseconds: u64,
    /// Fixed worker id. Unset, the runner picks `worker-<uuid>`. A trace run
    /// names its replicas `w1` and `w2`, the ids the JobLease model uses.
    pub worker_id: Option<String>,
}

impl Default for WorkerProductConfig {
    fn default() -> Self {
        Self {
            concurrency: 4,
            admin_token: None,
            job_timeout_seconds: 10 * 60,
            poll_interval_milliseconds: 250,
            worker_id: None,
        }
    }
}

impl WorkerProductConfig {
    /// Runner settings from this section, with `WorkerConfig` defaults for the rest.
    pub fn worker_config(&self) -> WorkerConfig {
        let defaults = WorkerConfig::default();
        WorkerConfig {
            worker_id: self.worker_id.clone().unwrap_or(defaults.worker_id.clone()),
            concurrency: self.concurrency,
            poll_interval: Duration::from_millis(self.poll_interval_milliseconds),
            job_timeout: Duration::from_secs(self.job_timeout_seconds),
            ..defaults
        }
    }
}

/// The JobLease trace of this process, written as `<role>-<HOSTNAME>` so
/// replicas that share `BAUKIT_TRACE_DIR` keep separate files. It writes
/// nothing unless the binary was built with `BAUKIT_TRACE_VALIDATION=1` and
/// `BAUKIT_TRACE_DIR` is set.
///
/// # Errors
///
/// [`StoreError::InvalidInput`] when `role` has characters a trace file name
/// does not allow.
pub fn job_trace(role: &str) -> Result<JobTrace, StoreError> {
    JobTrace::from_env(&trace_process(role))
}

/// Checks the drain against the runner's release reserve, not the job timeout,
/// because the runner releases attempts that outlive the drain back to pending.
///
/// # Errors
///
/// Returns [`DrainBudgetError`] when the release reserve and the flush reserve
/// do not fit in `drain_timeout`.
pub fn worker_drain_budget(
    drain_timeout: Duration,
    worker: &WorkerConfig,
) -> Result<DrainBudget, DrainBudgetError> {
    DrainBudget::new(drain_timeout, worker.release_reserve)
}

impl Validate for WorkerProductConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        if !(1..=64).contains(&self.concurrency) {
            errors.push(ValidationError::new(
                "worker.concurrency",
                "must be between 1 and 64",
            ));
        }
        for (field, value) in [
            ("worker.job_timeout_seconds", self.job_timeout_seconds),
            (
                "worker.poll_interval_milliseconds",
                self.poll_interval_milliseconds,
            ),
        ] {
            if value == 0 {
                errors.push(ValidationError::new(field, "must be greater than zero"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
    }
}

{% endif %}{% if context.auth_enabled %}#[derive(Clone, Default)]
pub struct InMemoryUserRepository {
    users: Arc<RwLock<BTreeMap<String, Uuid>>>,
}

impl InMemoryUserRepository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl UserRepository for InMemoryUserRepository {
    async fn resolve_subject(
        &self,
        subject: String,
        _authenticated_at: Option<jiff::Timestamp>,
    ) -> Result<InternalUser, RepositoryError> {
        let mut users = self
            .users
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = *users.entry(subject.clone()).or_insert_with(Uuid::now_v7);
        Ok(InternalUser { id, subject })
    }
}

impl baukit_auth::client_grant::GrantOwner for InMemoryUserRepository {
    async fn owner_of(
        &self,
        principal: &baukit_auth::Principal,
    ) -> Result<Option<Uuid>, baukit_auth::client_grant::GrantOwnerError> {
        self.resolve_subject(principal.subject().to_owned(), None)
            .await
            .map(|user| Some(user.id))
            .map_err(baukit_auth::client_grant::GrantOwnerError::new)
    }
}

impl baukit_auth::ApiTokenAuditAccount for InMemoryUserRepository {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, baukit_auth::ApiTokenStoreError> {
        let users = self
            .users
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        users
            .iter()
            .find(|(_, id)| **id == owner_id)
            .map(|(subject, _)| subject.clone())
            .ok_or_else(|| baukit_auth::ApiTokenStoreError::internal("the account is unknown"))
    }
}

{% endif %}{% if not context.auth_enabled and not context.platform %}/// The item adapter the binary picks at startup: Postgres when a database is configured,
/// otherwise the in-memory adapter.
#[derive(Clone)]
pub enum ItemStore {
    Postgres({{ context.app_crate }}_postgres::PostgresItemRepository),
    InMemory(InMemoryItemRepository),
}

impl ItemRepository for ItemStore {
    async fn list(&self, owner_id: &str) -> Result<Vec<Item>, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.list(owner_id).await,
            Self::InMemory(repository) => repository.list(owner_id).await,
        }
    }

    async fn get(&self, owner_id: &str, id: Uuid) -> Result<Option<Item>, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.get(owner_id, id).await,
            Self::InMemory(repository) => repository.get(owner_id, id).await,
        }
    }

    async fn create(&self, item: Item) -> Result<Item, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.create(item).await,
            Self::InMemory(repository) => repository.create(item).await,
        }
    }

    async fn update(&self, item: Item) -> Result<Option<Item>, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.update(item).await,
            Self::InMemory(repository) => repository.update(item).await,
        }
    }

    async fn delete(&self, owner_id: &str, id: Uuid) -> Result<bool, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.delete(owner_id, id).await,
            Self::InMemory(repository) => repository.delete(owner_id, id).await,
        }
    }

    async fn pull(&self, owner_id: &str, pull: ItemPull) -> Result<ItemPullPage, RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.pull(owner_id, pull).await,
            Self::InMemory(repository) => repository.pull(owner_id, pull).await,
        }
    }

    async fn ready(&self) -> Result<(), RepositoryError> {
        match self {
            Self::Postgres(repository) => repository.ready().await,
            Self::InMemory(repository) => repository.ready().await,
        }
    }
}

{% endif %}/// A trace process name, `<role>-<HOSTNAME>`, so replicas that share `BAUKIT_TRACE_DIR` keep
/// separate files.
fn trace_process(role: &str) -> String {
    let host: String = std::env::var("HOSTNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if host.is_empty() {
        role.to_owned()
    } else {
        format!("{role}-{host}")
    }
}

/// The SyncPull trace of this process. It writes nothing unless the binary was built with
/// `BAUKIT_TRACE_VALIDATION=1` and `BAUKIT_TRACE_DIR` is set.
///
/// # Errors
///
/// [`SyncTraceError::Process`] when `role` has characters a trace file name does not allow.
pub fn sync_trace(role: &str) -> Result<SyncTrace, SyncTraceError> {
    SyncTrace::from_env(&trace_process(role))
}

pub fn operations_router<R: ItemRepository, C: Clock, S: SecretRng + 'static>(
    service: ItemService<R, C, S>,
    identity: ServiceIdentity,
    metrics: PrometheusHandle,
    exemplars: baukit_ops::ExemplarStore,
    traffic_gate: TrafficGate,
) -> Result<(Router, ReadinessRegistry), RegistrationError> {
    let readiness = ReadinessRegistry::new();
    readiness.register_fn_default("item_repository", move || {
        let service = service.clone();
        async move {
            service
                .ready()
                .await
                .map_err(|_| ReadinessError::new("item repository is unavailable"))
        }
    })?;
    let router = OpsRouter::new(identity, metrics)
        .with_readiness(readiness.clone())
        .with_exemplars(exemplars)
        .with_traffic_gate(traffic_gate)
        .into_router();
    Ok((router, readiness))
}

/// Log-level changes one client IP may make per [`LOG_LEVEL_PERIOD`] before the route answers 429.
pub const LOG_LEVEL_REQUESTS_PER_PERIOD: u64 = 10;
/// Refill period of the log-level route's IP quota.
pub const LOG_LEVEL_PERIOD: std::time::Duration = std::time::Duration::from_secs(60);

const SECRET_RELOAD_RESTARTS: usize = 3;
const DATABASE_CREDENTIALS_RESTARTS: usize = 3;

/// Keeps every `LiveSecret` of the configuration equal to its mounted file until shutdown.
pub fn spawn_secret_reload(
    tasks: &mut baukit_runtime::TaskSupervisor,
    secrets: baukit_config::SecretReloader,
    shutdown: &baukit_runtime::ShutdownToken,
) {
    let shutdown = shutdown.child_token();
    tasks.spawn(
        "secret-reload",
        baukit_runtime::RestartPolicy::Restart {
            max_restarts: SECRET_RELOAD_RESTARTS,
        },
        move || {
            let (secrets, shutdown) = (secrets.clone(), shutdown.clone());
            async move { baukit_runtime::reload_secrets(secrets, &shutdown).await }
        },
    );
}

/// Connects a pool and keeps it on the current login of `database` until shutdown.
///
/// Start [`spawn_secret_reload`] first, so that each attempt during startup reads a rotated login.
///
/// # Errors
///
/// Returns the error of [`baukit_ops::connect_with_backoff`].
pub async fn connect_database(
    tasks: &mut baukit_runtime::TaskSupervisor,
    database: &baukit_config::DatabaseConfig,
    startup_budget: std::time::Duration,
    shutdown: &baukit_runtime::ShutdownToken,
) -> Result<sqlx::PgPool, baukit_ops::StartupError<sqlx::Error>> {
    let pool = baukit_ops::connect_with_backoff(database, startup_budget).await?;
    let (refreshed, database, shutdown) = (pool.clone(), database.clone(), shutdown.child_token());
    tasks.spawn(
        "database-credentials",
        baukit_runtime::RestartPolicy::Restart {
            max_restarts: DATABASE_CREDENTIALS_RESTARTS,
        },
        move || {
            let (pool, database, shutdown) =
                (refreshed.clone(), database.clone(), shutdown.clone());
            async move { baukit_ops::refresh_credentials(&pool, &database, &shutdown).await }
        },
    );
    Ok(pool)
}

/// Merges `PUT /ops/log-level` into `operations` only when `ops.admin_token` is configured.
///
{% if context.auth_enabled %}/// The route sits behind its own in-memory IP limiter. Every accepted change records a
/// `config_changed` event in `audit` first; when that fails the filter stays and the route
/// answers 503.
///
/// # Errors
///
/// Returns an error when the log-level quota is invalid.
pub fn mount_log_level_route<A>(
    operations: Router,
    control: baukit_telemetry::LogLevelControl,
    admin_token: Option<&baukit_config::LiveSecret>,
    audit: A,
) -> Result<Router, baukit_ratelimit::QuotaError>
where
    A: baukit_audit::AuditEvents + Clone + 'static,
{
    let Some(token) = admin_token else {
        return Ok(operations);
    };
    let limits = operator_ip_limits(LOG_LEVEL_REQUESTS_PER_PERIOD, LOG_LEVEL_PERIOD)?;
    let route = baukit_ops::log_level::audited_log_level_router(control, token.clone(), audit);{% else %}/// The route sits behind its own in-memory IP limiter.
///
/// # Errors
///
/// Returns an error when the log-level quota is invalid.
pub fn mount_log_level_route(
    operations: Router,
    control: baukit_telemetry::LogLevelControl,
    admin_token: Option<&baukit_config::LiveSecret>,
) -> Result<Router, baukit_ratelimit::QuotaError> {
    let Some(token) = admin_token else {
        return Ok(operations);
    };
    let limits = operator_ip_limits(LOG_LEVEL_REQUESTS_PER_PERIOD, LOG_LEVEL_PERIOD)?;
    let route = baukit_ops::log_level::log_level_router(control, token.clone());{% endif %}
    Ok(operations.merge(rate_limited(route, Some(&limits))))
}

fn operator_ip_limits(
    requests: u64,
    period: std::time::Duration,
) -> Result<RateLimits, baukit_ratelimit::QuotaError> {
    let mut options = baukit_ratelimit::RateLimitOptions::default();
    options.identity.enabled = false;
    options.ip = baukit_ratelimit::RateLimitScopeOptions {
        enabled: true,
        quota: baukit_ratelimit::Quota::new(requests, period, OPERATOR_BURST)?,
    };
    Ok(RateLimits {
        store: baukit_ratelimit::SharedRateLimitStore::new(
            baukit_ratelimit::InMemoryRateLimitStore::default(),
        ),
        options,
    })
}

const OPERATOR_BURST: u64 = 0;{% if context.worker %}

pub fn worker_operations_router<H: JobHandler>(
    runner: WorkerRunner<H>,
    identity: ServiceIdentity,
    metrics: PrometheusHandle,
    exemplars: baukit_ops::ExemplarStore,
    traffic_gate: TrafficGate,
) -> Result<(Router, ReadinessRegistry), RegistrationError> {
    let readiness = ReadinessRegistry::new();
    let store_health = runner.store_health();
    readiness.register_fn_default("job_store", move || {
        let runner = runner.clone();
        let store_health = store_health.clone();
        async move {
            if !store_health.is_healthy() {
                return Err(ReadinessError::new("job store calls are failing"));
            }
            runner
                .ready()
                .await
                .map_err(|_| ReadinessError::new("job store cannot probe the durable outbox"))
        }
    })?;
    let router = OpsRouter::new(identity, metrics)
        .with_exemplars(exemplars)
        .with_readiness(readiness.clone())
        .with_traffic_gate(traffic_gate)
        .into_router();
    Ok((router, readiness))
}

/// Requeue calls one client IP may make per [`REQUEUE_PERIOD`] before the route answers 429.
pub const REQUEUE_REQUESTS_PER_PERIOD: u64 = 10;
/// Refill period of the requeue route's IP quota.
pub const REQUEUE_PERIOD: std::time::Duration = std::time::Duration::from_secs(60);

/// Merges the failed-job requeue route into `operations` only when an admin token is configured.
///
/// The route sits behind its own in-memory IP limiter, because the worker has no Redis store.
///
/// # Errors
///
/// Returns an error when the requeue quota is invalid.
pub fn mount_requeue_route<R: baukit_ops::jobs_admin::FailedJobRequeue>(
    operations: Router,
    requeue: std::sync::Arc<R>,
    job_types: &'static [&'static str],
    admin_token: Option<&baukit_config::LiveSecret>,
) -> Result<Router, baukit_ratelimit::QuotaError> {
    let Some(token) = admin_token else {
        return Ok(operations);
    };
    let limits = requeue_limits()?;
    let requeue =
        baukit_ops::jobs_admin::requeue_failed_jobs_router(requeue, job_types, token.clone());
    Ok(operations.merge(rate_limited(requeue, Some(&limits))))
}

fn requeue_limits() -> Result<RateLimits, baukit_ratelimit::QuotaError> {
    operator_ip_limits(REQUEUE_REQUESTS_PER_PERIOD, REQUEUE_PERIOD)
}{% endif %}{% if context.auth_enabled %}

/// The identity provider's account deleter, picked from `auth.provider` at startup.
pub enum IdentityDeleter {
    Keycloak(baukit_erasure::KeycloakAccountDeleter),
    Clerk(baukit_erasure::ClerkAccountDeleter),
    WorkOs(baukit_erasure::WorkOsAccountDeleter),
}

impl IdentityDeleter {
    fn provider_id(&self) -> &'static str {
        match self {
            Self::Keycloak(_) => "keycloak",
            Self::Clerk(_) => "clerk",
            Self::WorkOs(_) => "workos",
        }
    }
}

impl IdentityAccountDeleter for IdentityDeleter {
    async fn delete_account(
        &self,
        subject: &str,
    ) -> Result<(), baukit_erasure::IdentityDeletionError> {
        match self {
            Self::Keycloak(deleter) => deleter.delete_account(subject).await,
            Self::Clerk(deleter) => deleter.delete_account(subject).await,
            Self::WorkOs(deleter) => deleter.delete_account(subject).await,
        }
    }

    async fn probe(&self) -> Result<(), baukit_erasure::IdentityDeletionError> {
        match self {
            Self::Keycloak(deleter) => deleter.probe().await,
            Self::Clerk(deleter) => deleter.probe().await,
            Self::WorkOs(deleter) => deleter.probe().await,
        }
    }
}

/// The audit chain this deployment appends to. One product deployment is one tenant.
pub const AUDIT_TENANT: &str = "{{ context.app_name }}";
/// The audit log, with a copy of what a user may see in the activity feed of the account. It copies
/// only inside a feed scope, which `account_layers` opens for each request.
pub type ProductAuditEvents = baukit_erasure::FeedAuditEvents<
    baukit_audit::PostgresAuditEvents,
    baukit_audit::PostgresActivityLog,
>;

/// Records erasures, sign-ins, data key changes and the calls of operator routes in the
/// hash-chained audit log.
pub fn audit_events(pool: sqlx::PgPool) -> Result<ProductAuditEvents, baukit_audit::AuditError> {
    let feed = baukit_audit::PostgresActivityLog::new(pool.clone());
    audit_log(pool).map(|audit| baukit_erasure::FeedAuditEvents::new(audit, feed))
}

fn audit_log(
    pool: sqlx::PgPool,
) -> Result<baukit_audit::PostgresAuditEvents, baukit_audit::AuditError> {
    let tenant = baukit_audit::TenantId::new(AUDIT_TENANT)?;
    Ok(baukit_audit::PostgresAuditEvents::new(pool, tenant))
}

/// The activity feed that the product reads, with the names of credentials and items.
pub type ProductActivity = ActivityApi<baukit_audit::PostgresActivityLog, ProductActivityLabels>;

pub type ProductActivityLabels = (
    baukit_data_subject::activity::PostgresCredentialLabels,
    {{ context.app_crate }}_postgres::ItemLabels,
);

/// The feed in PostgreSQL. Add the labels of a new kind of target here.
pub fn product_activity(pool: &sqlx::PgPool) -> ProductActivity {
    ActivityApi {
        log: baukit_audit::PostgresActivityLog::new(pool.clone()),
        labels: (
            baukit_data_subject::activity::PostgresCredentialLabels::new(pool.clone()),
            {{ context.app_crate }}_postgres::ItemLabels::new(pool.clone()),
        ),
    }
}

/// The consent store the API runs on; every change lands in the audit chain.
pub type ProductConsentStore =
    baukit_data_subject::consent::PostgresConsentStore<ProductAuditEvents>;

/// Consent records in PostgreSQL, audited in the same transaction.
pub fn consent_store(pool: sqlx::PgPool) -> Result<ProductConsentStore, baukit_audit::AuditError> {
    Ok(
        baukit_data_subject::consent::PostgresConsentStore::new(pool.clone())
            .with_audit_events(audit_events(pool)?),
    )
}

/// Deletes the product rows and the activity feed of an account and records each withdrawn consent in the audit chain.
pub fn profile_erasure(
    pool: sqlx::PgPool,
) -> Result<PostgresProfileErasure, baukit_audit::AuditError> {
    let feed = baukit_audit::PostgresActivityLog::new(pool.clone());
    audit_log(pool).map(|audit| PostgresProfileErasure::new(audit, feed))
}

pub type IdentityErasureService =
    baukit_erasure::ErasureService<Arc<IdentityDeleter>, ProductAuditEvents>;
pub type IdentityDeletionHandler = baukit_erasure::IdentityDeletionHandler<Arc<IdentityDeleter>>;

fn local_backend_auth() -> baukit_auth::client_auth::ClientAuth {
    baukit_auth::client_auth::ClientAuth::ClientSecretPost {
        client_secret: baukit_config::LiveSecret::fixed(baukit_config::Secret::new(
            "local-backend-secret".to_owned(),
        )),
    }
}

const REFUSED_KEYCLOAK_ADMIN: &str = "account deletion refuses its settings: \
    auth.identity_admin_base_url must be an HTTPS URL, or HTTP on a loopback host in the local \
    environment, without credentials, query or fragment, and auth.identity_admin_realm, \
    auth.audience and auth.identity_admin_client_auth must name a client with a credential";
const REFUSED_PROVIDER_API: &str = "account deletion refuses its settings: \
    auth.identity_admin_base_url must be an HTTPS URL, or HTTP on a loopback host in the local \
    environment, without credentials, query or fragment, and \
    auth.identity_admin_client_secret must not be empty";

/// The account deleter that `identity_erasure` gives the API and the deletion jobs.
pub fn identity_deleter(
    auth: &AuthConfig,
    environment: baukit_config::Environment,
) -> Result<IdentityDeleter, Box<dyn std::error::Error>> {
    let local = environment == baukit_config::Environment::Local;
    let api_config = || -> Result<baukit_erasure::ApiDeletionConfig, std::io::Error> {
        Ok(baukit_erasure::ApiDeletionConfig {
            base_url: auth.identity_admin_base_url.clone(),
            api_key: auth.identity_admin_client_secret.clone().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "provider API key is required for identity erasure",
                )
            })?,
            allow_local_http: local,
        })
    };
    Ok(match auth.provider {
        AuthProvider::Oidc => IdentityDeleter::Keycloak(
            baukit_erasure::KeycloakAccountDeleter::new(baukit_erasure::KeycloakDeletionConfig {
                base_url: auth.identity_admin_base_url.clone(),
                realm: auth.identity_admin_realm.clone(),
                client_id: auth.audience.clone(),
                client_auth: auth
                    .identity_admin_client_auth
                    .clone()
                    .or_else(|| local.then(local_backend_auth))
                    .ok_or("auth.identity_admin_client_auth is required for identity erasure")?,
                allow_local_http: local,
            })
            .map_err(|_| REFUSED_KEYCLOAK_ADMIN)?,
        ),
        AuthProvider::Clerk => IdentityDeleter::Clerk(
            baukit_erasure::ClerkAccountDeleter::new(api_config()?)
                .map_err(|_| REFUSED_PROVIDER_API)?,
        ),
        AuthProvider::Workos => IdentityDeleter::WorkOs(
            baukit_erasure::WorkOsAccountDeleter::new(api_config()?)
                .map_err(|_| REFUSED_PROVIDER_API)?,
        ),
    })
}

pub fn identity_erasure(
    pool: sqlx::PgPool,
    auth: &AuthConfig,
    environment: baukit_config::Environment,
    hash_keys: baukit_erasure::ErasureHashKeys,
) -> Result<(IdentityErasureService, IdentityDeletionHandler), Box<dyn std::error::Error>> {
    let deleter = identity_deleter(auth, environment)?;
    let provider = deleter.provider_id();
    let deleter = Arc::new(deleter);
    let audit = audit_events(pool.clone())?;
    let store = baukit_erasure::PostgresErasureStore::new(pool, hash_keys).with_trace(
        baukit_erasure::ErasureTrace::from_env(&trace_process("api"))?,
    );
    let handler = baukit_erasure::IdentityDeletionHandler::new(
        store.clone(),
        provider.into(),
        Arc::clone(&deleter),
    );
    let service = baukit_erasure::ErasureService::new(
        store,
        baukit_erasure::IdentityRetention::Delete {
            deleter,
            provider_id: provider.into(),
            inline_timeout: std::time::Duration::from_secs(3),
            max_attempts: 100,
        },
    )?
    .with_audit_events(audit);
    Ok((service, handler))
}{% endif %}
