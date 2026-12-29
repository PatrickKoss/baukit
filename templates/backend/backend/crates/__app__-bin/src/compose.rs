use std::error::Error;
{% if context.auth_enabled %}use std::sync::Arc;
{% endif %}{% if context.auth_enabled %}use std::time::Duration;
{% endif %}
use axum::{Router, http::Method};
{% if context.auth_enabled %}use baukit_auth::{
    ApiTokenAuditAccount, ApiTokenVerifier, AuthState, IdentityVerifier, ProviderVerifier,
    browser_session::PendingRotations,
    client_grant::{GrantCheck, GrantOwner},
};
{% endif %}use baukit_config::{% if context.auth_enabled %}{BaukitConfig, Environment}{% else %}BaukitConfig{% endif %};
use baukit_core::{clock::SystemClock, rng::OsSecretRng};
{% if context.auth_enabled %}use baukit_http::{
    CLIENT_TELEMETRY_ROUTE, ClientTelemetryOptions, HttpOptions, HttpOptionsError,
    client_telemetry_router,
};
{% else %}use baukit_http::{CLIENT_TELEMETRY_ROUTE, ClientTelemetryOptions, client_telemetry_router};
{% endif %}{% if context.mcp %}use baukit_mcp::ClientGrantPolicy;
{% endif %}{% if context.auth_enabled %}use baukit_ratelimit::{RateLimitOptions, RedisRateLimitStore, SharedRateLimitStore};
{% else %}use baukit_ratelimit::{InMemoryRateLimitStore, RateLimitOptions, SharedRateLimitStore};
{% endif %}{% if context.auth_enabled or context.platform %}use sqlx::PgPool;
{% endif %}
{% if not context.auth_enabled %}use {{ context.app_crate }}_api::finalize_api;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_api::access::access_table;
{% endif %}{% if context.auth_enabled and context.platform %}use {{ context.app_crate }}_api::account_layers;
{% endif %}use {{ context.app_crate }}_api::routes;
use {{ context.app_crate }}_api::{ApiItemService, ApiPorts, ApiState};
{% if context.auth_enabled %}use {{ context.app_crate }}_api::{finalize_with_options, http_options};
{% endif %}{% if context.auth_enabled or context.platform %}
use {{ context.app_crate }}_postgres::PostgresItemRepository;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
{% endif %}
{% if context.auth_enabled %}use crate::IdentityDeleter;
use crate::{
    BrowserSessionDependencies, BrowserSessionKeys, browser_session_router, manage_url,
    protect_routes,
};
{% endif %}{% if not context.auth_enabled and not context.platform %}use crate::ItemStore;
{% endif %}{% if context.auth_enabled %}use crate::{ProductConfig, RateLimits, SECURITY_TXT_ROUTE, feature_flags, security_txt_router};
{% else %}use crate::{
    ProductConfig, RateLimits, SECURITY_TXT_ROUTE, feature_flags, rate_limited, security_txt_router,
};
{% endif %}{% if context.mcp %}use crate::{mcp_policy, mcp_verifier};
{% endif %}{% if context.auth_enabled %}
const HSTS_MAX_AGE: Duration = Duration::from_secs(365 * 24 * 60 * 60);
{% endif %}{% if context.auth_enabled %}const BROWSER_SESSION_ROUTES: [&str; 4] = [
    "/auth/session/return",
    "/auth/session/exchange",
    "/auth/session/refresh",
    "/auth/session/logout",
];
{% endif %}{% if context.mcp %}const MCP_POST_ROUTES: [&str; 1] = ["/mcp"];
const MCP_GET_ROUTES: [&str; 2] = [
    "/.well-known/oauth-protected-resource",
    "/.well-known/oauth-protected-resource/mcp",
];
{% endif %}{% if context.platform %}const PLATFORM_INBOUND_ROUTE: &str = "/platform/inbound";
{% endif %}
/// The adapters the binary runs the API on. It only names types and has no values.
pub enum ProductPorts {}

impl ApiPorts for ProductPorts {
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
{% if context.auth_enabled %}    type Items = PostgresItemRepository;
    type Users = PostgresUserRepository;
    type IdentityDeleter = Arc<IdentityDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = crate::ProductAuditEvents;
    type Consent = crate::ProductConsentStore;
    type ApiTokens = crate::ProductApiTokenStore;
    type ClientGrants = crate::ProductClientGrantStore;
    type SelectableObjects = crate::ProductSelectableObjects;
    type PendingActions = crate::ProductPendingActionStore;
    type Activity = baukit_audit::PostgresActivityLog;
    type ActivityLabels = crate::ProductActivityLabels;
{% elif context.platform %}    type Items = PostgresItemRepository;
{% else %}    type Items = ItemStore;
{% endif %}}

/// The API state the binary serves.
pub type ProductApiState = ApiState<ProductPorts>;

/// The dependencies the binary composes the API from.
pub type ProductApiDependencies = ApiDependencies<ProductPorts>;

/// Client error reports from the web and mobile apps. Callers sign in after errors can
/// happen, so the relay takes no credentials and sits in the IP rate-limit bucket.
fn client_telemetry() -> Router {
    client_telemetry_router(ClientTelemetryOptions::default())
}

/// Everything [`compose_api`] needs besides configuration.
pub struct ApiDependencies<P: ApiPorts{% if context.auth_enabled %}, V = ProviderVerifier{% endif %}> {
{% if context.auth_enabled or context.platform %}    pub pool: PgPool,
{% endif %}    pub item_service: ApiItemService<P>,
{% if context.auth_enabled %}    pub session_keys: BrowserSessionKeys,
    pub api_state: ApiState<P>,
    /// Verifies the tokens of the identity provider. `compose_api` puts the API tokens in front.
    pub auth: Arc<V>,
{% endif %}{% if context.mcp %}    pub verifier: Arc<ProviderVerifier>,
{% endif %}    /// Replaces the configured rate-limit store. Tests pass an in-memory store here.
    pub rate_limit_store: Option<SharedRateLimitStore>,
}

/// The public API router plus the routes merged outside the OpenAPI document.
pub struct ComposedApi {
    pub router: Router,
    /// Every route a late router serves, as `(method, path)`.
    pub late_routes: Vec<(Method, &'static str)>,
{% if context.auth_enabled %}    /// Refreshes whose new token is not stored yet. The binary waits for them on shutdown.
    pub pending_rotations: Option<PendingRotations>,
{% endif %}}
{% if context.auth_enabled %}
/// Builds the public API with every layer the binary serves.
///
/// # Errors
///
/// Returns an error when rate-limit, HTTP, browser-session, MCP or platform configuration is invalid,
/// `auth.manage_url` is missing or wrong, a route of the OpenAPI document has no access rule or a
/// backing service cannot be reached.
pub async fn compose_api<P: ApiPorts, V: IdentityVerifier>(
    config: &BaukitConfig<ProductConfig>,
    deps: &ApiDependencies<P, V>,
) -> Result<ComposedApi, Box<dyn Error>>
where
    P::Users: GrantOwner + ApiTokenAuditAccount + Clone,
{
    let rate_limit_options = RateLimitOptions::from_config(&config.rate_limit)?;
    let redis = match deps.rate_limit_store {
        Some(_) => None,
        None => {
            RedisRateLimitStore::connect_if_enabled(&rate_limit_options, config.startup.budget)
                .await?
        }
    };
    let limits = rate_limits(deps, &rate_limit_options, redis.as_ref());
    let mut http = public_http_options(config)?;
    let access = access_table()?;
    let users = deps.api_state.users.repository();
    let credentials = deps.api_state.credentials.clone();
    let grants = GrantCheck::new(credentials.grants, Arc::clone(users), manage_url(config)?);
    let tokens = credentials
        .tokens
        .with_audit_account(P::Users::clone(users));
    let auth = AuthState::new(ApiTokenVerifier::new(tokens, Arc::clone(&deps.auth)));
    let mut late = vec![security_txt_router(), client_telemetry()];
    let mut late_routes = vec![
        (Method::GET, SECURITY_TXT_ROUTE),
        (Method::POST, CLIENT_TELEMETRY_ROUTE),
    ];
    let mut pending_rotations = None;
    if config.product.auth.browser_session.enabled {
        http.allow_credentials = true;
        let sessions = session_router(config, deps, &http, &rate_limit_options, redis).await?;
        if let Some((router, pending)) = sessions {
            late.push(router);
            pending_rotations = Some(pending);
            late_routes.extend(BROWSER_SESSION_ROUTES.map(|path| (Method::POST, path)));
        }
    }
{% if context.platform %}    let erasures = deps.api_state.erasure.service.store().clone();
    let platform = crate::platform::compose(deps.pool.clone(), &config.product, erasures)?;
    if !config.product.platform.standalone() {
        late_routes.push((Method::POST, PLATFORM_INBOUND_ROUTE));
    }
    late.push(platform.router);
{% endif %}{% if context.mcp %}    let item_reads = Arc::new(deps.item_service.clone());
    let accounts = deps.api_state.account_scopes();
    // baukit_mcp limits verified callers itself; the IP limiter covers requests with invalid tokens.
    let mcp = baukit_mcp::router(
        config.product.mcp.clone(),
        mcp_caller_verifier(config, &deps.verifier).await?,
        {{ context.app_crate }}_mcp::services(item_reads, accounts),
        mcp_store(config, limits.as_ref())?,
        ClientGrantPolicy::new(
            mcp_policy(&config.product.auth, &config.product.mcp)?,
            grants.clone(),
        ),
    )
    .await?;
    if config.product.mcp.enabled {
        late_routes.extend(MCP_POST_ROUTES.map(|path| (Method::POST, path)));
        late_routes.extend(MCP_GET_ROUTES.map(|path| (Method::GET, path)));
    }
    late.push(mcp);
{% endif %}    let api = protect_routes(
        routes(deps.api_state.clone()),
        late,
        auth{% if context.platform %}.clone(){% endif %},
        grants{% if context.platform %}.clone(){% endif %},
        &access,
        limits.as_ref(),
    )?;
{% if context.platform %}    let organizations = account_layers(platform.organization_routes, &deps.api_state);
    let api = api
        .merge(protect_routes(
            organizations,
            [],
            auth,
            grants,
            &access,
            limits.as_ref(),
        )?)
        .layer(axum::Extension(platform.entitlements));
{% endif %}    let api = api.layer(axum::Extension(Arc::new(feature_flags(
        &config.product.flags,
        std::env::vars(),
    )?)));
    Ok(ComposedApi {
        router: finalize_with_options(api, http),
        late_routes,
        pending_rotations,
    })
}

fn rate_limits<P: ApiPorts, V>(
    deps: &ApiDependencies<P, V>,
    options: &RateLimitOptions,
    redis: Option<&RedisRateLimitStore>,
) -> Option<RateLimits> {
    if !options.is_enabled() {
        return None;
    }
    let store = deps
        .rate_limit_store
        .clone()
        .or_else(|| redis.cloned().map(SharedRateLimitStore::new))?;
    Some(RateLimits {
        store,
        options: options.clone(),
    })
}

async fn session_router<P: ApiPorts, V: IdentityVerifier>(
    config: &BaukitConfig<ProductConfig>,
    deps: &ApiDependencies<P, V>,
    http: &HttpOptions,
    rate_limit: &RateLimitOptions,
    rate_limit_store: Option<RedisRateLimitStore>,
) -> Result<Option<(Router, PendingRotations)>, Box<dyn Error>> {
    let dependencies = BrowserSessionDependencies {
        issuer: &config.product.auth.issuer,
        http,
        pool: deps.pool.clone(),
        erasures: deps.api_state.erasure.service.store().clone(),
        keys: deps.session_keys.clone(),
        rate_limit,
        rate_limit_store,
        environment: config.environment,
        startup_budget: config.startup.budget,
    };
    browser_session_router(&config.product.auth.browser_session, dependencies).await
}

fn public_http_options(
    config: &BaukitConfig<ProductConfig>,
) -> Result<HttpOptions, HttpOptionsError> {
    let options = http_options(&config.http, config.environment)?;
    if config.environment == Environment::Local {
        return Ok(options);
    }
    Ok(options.with_hsts(HSTS_MAX_AGE))
}
{% if context.mcp %}
fn mcp_store(
    config: &BaukitConfig<ProductConfig>,
    limits: Option<&RateLimits>,
) -> Result<SharedRateLimitStore, Box<dyn Error>> {
    match limits {
        Some(limits) => Ok(limits.store.clone()),
        None if config.environment == Environment::Local || !config.product.mcp.enabled => Ok(
            SharedRateLimitStore::new(baukit_ratelimit::InMemoryRateLimitStore::default()),
        ),
        None => {
            Err("remote MCP requires a shared rate-limit store outside local development".into())
        }
    }
}

async fn mcp_caller_verifier(
    config: &BaukitConfig<ProductConfig>,
    verifier: &Arc<ProviderVerifier>,
) -> Result<Arc<ProviderVerifier>, Box<dyn Error>> {
    if config.product.mcp.enabled {
        return mcp_verifier(
            &config.product.auth,
            &config.product.mcp,
            config.startup.budget,
        )
        .await;
    }
    Ok(Arc::clone(verifier))
}
{% endif %}{% else %}
/// Builds the public API with every layer the binary serves.
///
/// # Errors
///
/// Returns an error when rate-limit, HTTP or platform configuration is invalid.
pub fn compose_api<P: ApiPorts>(
    config: &BaukitConfig<ProductConfig>,
    deps: &ApiDependencies<P>,
) -> Result<ComposedApi, Box<dyn Error>> {
    let options = RateLimitOptions::from_config(&config.rate_limit)?;
    // Without auth there is no Redis in the stack, so each replica keeps its own IP buckets.
    let store = deps
        .rate_limit_store
        .clone()
        .unwrap_or_else(|| SharedRateLimitStore::new(InMemoryRateLimitStore::default()));
    let limits = options.is_enabled().then(|| RateLimits { store, options });
    let api = routes(ApiState::<P> {
        items: deps.item_service.clone(),
    });
    let api = rate_limited(api, limits.as_ref())
        .merge(rate_limited(security_txt_router(), limits.as_ref()))
        .merge(rate_limited(client_telemetry(), limits.as_ref()));
{% if context.platform %}    let mut late_routes = vec![
        (Method::GET, SECURITY_TXT_ROUTE),
        (Method::POST, CLIENT_TELEMETRY_ROUTE),
    ];
    let platform = crate::platform::compose(deps.pool.clone(), &config.product)?;
    if !config.product.platform.standalone() {
        late_routes.push((Method::POST, PLATFORM_INBOUND_ROUTE));
    }
    let api = api
        .merge(rate_limited(platform.router, limits.as_ref()))
        .layer(axum::Extension(platform.entitlements));
{% else %}    let late_routes = vec![
        (Method::GET, SECURITY_TXT_ROUTE),
        (Method::POST, CLIENT_TELEMETRY_ROUTE),
    ];
{% endif %}    let api = api.layer(axum::Extension(std::sync::Arc::new(feature_flags(
        &config.product.flags,
        std::env::vars(),
    )?)));
    Ok(ComposedApi {
        router: finalize_api(api, &config.http, config.environment)?,
        late_routes,
    })
}
{% endif %}