{% if context.auth_enabled %}use std::sync::Arc;
{% endif %}use std::{error::Error, net::SocketAddr, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
{% if context.auth_enabled %}use baukit_auth::{AuthState, IdentityVerifier, ProviderVerifier};
{% endif %}{% if context.platform %}use baukit_config::{BaukitConfig, LiveSecret, RateLimitScopeConfig, Secret};
{% else %}use baukit_config::{BaukitConfig, RateLimitScopeConfig};
{% endif %}use baukit_ratelimit::{InMemoryRateLimitStore, SharedRateLimitStore};
use serde_json::Value;
use tower::ServiceExt as _;

use crate::support::openapi_responses::conforming;
use crate::support::ports::InMemoryPorts;
{% if context.auth_enabled %}use crate::support::ports::{test_consent, test_credentials, test_pending_actions};
use crate::support::sessions::{self, AUDIENCE};
{% endif %}
{% if context.auth_enabled %}use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::ErasureApi;
{% endif %}use {{ context.app_crate }}_bin::ApiDependencies;
use {{ context.app_crate }}_bin::ComposedApi;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::InMemoryUserRepository;
{% endif %}use {{ context.app_crate }}_bin::ProductConfig;
use {{ context.app_crate }}_bin::compose_api;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::profile_erasure;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
{% if context.auth_enabled %}const WEB_ORIGIN: &str = "http://localhost:5173";

/// Erasure wiring the composed tests pass in, with a fake identity deleter.
pub type TestErasureApi =
    ErasureApi<Arc<baukit_test::FakeIdentityAccountDeleter>, PostgresProfileErasure>;
{% endif %}pub const BODY_LIMIT: usize = 1024;
const RESPONSE_LIMIT: usize = 1024 * 1024;
const PERIOD: Duration = Duration::from_secs(60);
{% if context.auth_enabled or context.platform %}const UNREACHABLE_DATABASE: &str = "postgres://unused:unused@127.0.0.1:1/unused";
{% endif %}{% if context.platform %}/// Hub mode, so the composed router serves the documented `/platform/inbound` route.
const HUB: &str = "https://hub.invalid";
{% endif %}
/// Routes merged outside the OpenAPI document. A late router missing here fails G-03.
pub const LATE_ROUTES: [(&str, &str); 10] = [
    ("GET", "/.well-known/security.txt"),
    ("POST", "/telemetry/v1/logs"),
    ("POST", "/auth/session/return"),
    ("POST", "/auth/session/exchange"),
    ("POST", "/auth/session/refresh"),
    ("POST", "/auth/session/logout"),
    ("POST", "/mcp"),
    ("GET", "/.well-known/oauth-protected-resource"),
    ("GET", "/.well-known/oauth-protected-resource/mcp"),
    ("POST", "/platform/inbound"),
];

pub struct Quota {
    pub requests: u64,
    pub burst: u64,
}

impl Quota {
    pub const ONE: Self = Self {
        requests: 1,
        burst: 0,
    };
    pub const GENEROUS: Self = Self {
        requests: 100_000,
        burst: 100_000,
    };
}

pub struct Composed {
    pub api: ComposedApi,
{% if context.auth_enabled %}    pub issuer: baukit_test::MockOidcServer,
{% endif %}}

pub fn config(quota: &Quota) -> BaukitConfig<ProductConfig> {
    let mut config = BaukitConfig::<ProductConfig>::default();
    let scope = RateLimitScopeConfig {
        enabled: true,
        requests_per_period: quota.requests,
        period: PERIOD,
        burst: quota.burst,
    };
    config.rate_limit.identity = scope.clone();
    config.rate_limit.ip = scope;
    config.http.body_size_limit = BODY_LIMIT;
{% if context.auth_enabled %}    config.http.cors_allowed_origins = vec![WEB_ORIGIN.to_owned()];
{% endif %}{% if context.platform %}    config.product.platform.hub_issuer = Some(HUB.to_owned());
    config.product.platform.jwks_url = Some(format!("{HUB}/keys"));
    "composed_fixture".clone_into(&mut config.product.platform.product_id);
    "identity_hub".clone_into(&mut config.product.platform.source_app);
    config.product.platform.receiver_secret = Some(LiveSecret::fixed(Secret::new(
        "composed-receiver-secret".to_owned(),
    )));
    config.product.platform_hub.ticket_url = Some(format!("{HUB}/tickets"));
{% if not context.auth_enabled %}    config.product.platform_hub.api_url = Some(HUB.to_owned());
{% endif %}    config.product.platform_hub.service_token = Some(LiveSecret::fixed(Secret::new(
        "composed-service-token".to_owned(),
    )));
{% endif %}    config
}
{% if context.auth_enabled %}
/// Composes the API against a mock issuer. `erasure` defaults to a store on an unreachable database.
pub async fn compose(
    quota: &Quota,
    erasure: Option<TestErasureApi>,
) -> Result<Composed, Box<dyn Error>> {
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = Arc::new(sessions::verifier(&issuer).await?);
    compose_with(quota, erasure, issuer, verifier).await
}

/// Composes the API with `verifier` in front of the routes. The handlers' own
/// state verifies against a fresh OIDC verifier for the same issuer.
pub async fn compose_with<V: IdentityVerifier>(
    quota: &Quota,
    erasure: Option<TestErasureApi>,
    issuer: baukit_test::MockOidcServer,
    verifier: Arc<V>,
) -> Result<Composed, Box<dyn Error>> {
    let state_verifier = Arc::new(ProviderVerifier::from(sessions::verifier(&issuer).await?));
    let mut config = config(quota);
    config.product.auth.issuer = issuer.issuer().to_owned();
    AUDIENCE.clone_into(&mut config.product.auth.audience);
{% if context.auth_oidc %}    config.product.auth.browser_session.enabled = true;
{% endif %}{% if context.mcp and context.auth_oidc %}    config.product.mcp.enabled = true;
    config.product.mcp.issuer = issuer.issuer().to_owned();
    "http://localhost/mcp".clone_into(&mut config.product.mcp.resource_url);
    config.product.mcp.allowed_hosts = vec!["localhost".to_owned()];
{% endif %}    let pool = sqlx::PgPool::connect_lazy(UNREACHABLE_DATABASE)?;
    let erasure = match erasure {
        Some(erasure) => erasure,
        None => unreachable_erasure(pool.clone())?,
    };
    let items = crate::support::ports::sim_item_service(Arc::new(InMemoryItemRepository::new()));
    let deps = ApiDependencies {
        session_keys: {{ context.app_crate }}_bin::browser_session_keys(
            pool.clone(),
            &config.product.data_keys,
            config.environment,
        )?,
        pool,
        item_service: items.clone(),
        api_state: ApiState::<InMemoryPorts> {
            items,
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::from_shared({% if context.mcp %}Arc::clone(&state_verifier){% else %}state_verifier{% endif %}),
            erasure,
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
        },
        auth: verifier,
{% if context.mcp %}        verifier: state_verifier,
{% endif %}        rate_limit_store: Some(SharedRateLimitStore::new(InMemoryRateLimitStore::default())),
    };
    Ok(Composed {
        api: compose_api(&config, &deps).await?,
        issuer,
    })
}

fn unreachable_erasure(pool: sqlx::PgPool) -> Result<TestErasureApi, Box<dyn Error>> {
    let store = baukit_erasure::PostgresErasureStore::new(
        pool.clone(),
        baukit_erasure::ErasureHashKeys::new(
            pool.clone(),
            baukit_erasure::test_support::test_root_key(),
        )?,
    );
    Ok(ErasureApi {
        service: baukit_erasure::ErasureService::new(
            store,
            baukit_erasure::IdentityRetention::Delete {
                deleter: Arc::new(baukit_test::FakeIdentityAccountDeleter::default()),
                provider_id: "keycloak".into(),
                inline_timeout: Duration::from_secs(1),
                max_attempts: 3,
            },
        )?,
        product: Arc::new(profile_erasure(pool)?),
    })
}
{% else %}
pub fn compose(quota: &Quota) -> Result<Composed, Box<dyn Error>> {
    let config = config(quota);
    let deps = ApiDependencies::<InMemoryPorts> {
{% if context.platform %}        pool: sqlx::PgPool::connect_lazy(UNREACHABLE_DATABASE)?,
{% endif %}        item_service: crate::support::ports::sim_item_service(std::sync::Arc::new(
            InMemoryItemRepository::new(),
        )),
        rate_limit_store: Some(SharedRateLimitStore::new(InMemoryRateLimitStore::default())),
    };
    Ok(Composed {
        api: compose_api(&config, &deps)?,
    })
}
{% endif %}
pub fn openapi() -> Result<Value, Box<dyn Error>> {
    let document = {{ context.app_crate }}_api::openapi_document();
    Ok(serde_json::to_value(document)?)
}

/// Every `(METHOD, path)` the composed router serves, with path parameters replaced by a nil UUID.
pub fn inventory(composed: &ComposedApi) -> Result<Vec<(Method, String)>, Box<dyn Error>> {
    let document = openapi()?;
    let paths = document
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("the OpenAPI document has no paths")?;
    let mut routes = Vec::new();
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        for method in item.keys() {
            routes.push((
                Method::from_bytes(method.to_uppercase().as_bytes())?,
                concrete(path),
            ));
        }
    }
    for (method, path) in &composed.late_routes {
        routes.push((method.clone(), (*path).to_owned()));
    }
    Ok(routes)
}

pub fn assert_late_routes_listed(composed: &ComposedApi) {
    for (method, path) in &composed.late_routes {
        assert!(
            LATE_ROUTES.contains(&(method.as_str(), *path)),
            "late route {method} {path} is not in LATE_ROUTES; add it so G-03 covers it"
        );
    }
}

{% if context.auth_enabled %}/// OpenAPI path templates. The template documents only bearer-secured operations.
pub fn secured_paths() -> Result<Vec<String>, Box<dyn Error>> {
    Ok(openapi()?
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("the OpenAPI document has no paths")?
        .keys()
        .cloned()
        .collect())
}

pub fn is_secured(templates: &[String], path: &str) -> bool {
    let path = path.split('?').next().unwrap_or_default();
    templates.iter().any(|template| {
        let expected: Vec<&str> = template.split('/').collect();
        let actual: Vec<&str> = path.split('/').collect();
        expected.len() == actual.len()
            && expected
                .iter()
                .zip(&actual)
                .all(|(expected, actual)| expected.starts_with('{') || expected == actual)
    })
}

/// Bearer tokens a verifier must reject: random kid, `alg: none`, HS256 confusion, expired.
pub fn hostile_tokens(issuer: &baukit_test::MockOidcServer) -> Result<Vec<String>, Box<dyn Error>> {
    let claims = issuer.claims("attacker", AUDIENCE, Duration::from_secs(60))?;
    let expired = claims.clone().expires_at(1);
    Ok(vec![
        issuer.mint_with_key_id(&claims, "random-kid")?,
        baukit_test::unsigned_token(&claims)?,
        baukit_test::hs256_token(b"guessed-secret", &claims)?,
        issuer.mint(&expired)?,
    ])
}

{% endif %}fn concrete(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.starts_with('{') {
                "00000000-0000-0000-0000-000000000000"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
}

pub fn request(
    method: Method,
    path: &str,
    peer: SocketAddr,
    authorization: Option<&str>,
    body: Vec<u8>,
) -> Result<Request<Body>, Box<dyn Error>> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(authorization) = authorization {
        builder = builder.header(header::AUTHORIZATION, authorization);
    }
    if !body.is_empty() {
        builder = builder.header(header::CONTENT_LENGTH, body.len());
    }
    let mut request = builder.body(Body::from(body))?;
    request.extensions_mut().insert(ConnectInfo(peer));
    Ok(request)
}

/// Sends `request` and checks a response to a documented operation against the OpenAPI document,
/// then fails on any `always!` the request broke.
pub async fn send(router: &Router, request: Request<Body>) -> Result<Reply, Box<dyn Error>> {
    let response = conforming(router.clone(), openapi()?)
        .oneshot(request)
        .await?;
    let status = response.status();
    let headers = response.headers().clone();
    to_bytes(response.into_body(), RESPONSE_LIMIT).await?;
    baukit_test::assertions::check();
    Ok(Reply { status, headers })
}

/// The layer that answers with a request ID also records the HTTP metrics and the access log.
pub fn assert_finalized(label: &str, headers: &HeaderMap) {
    assert!(
        headers.contains_key(baukit_http::X_REQUEST_ID),
        "{label}: no X-Request-Id, so the request is not in http_requests_total; merge the route before `finalize_with_options` in compose.rs"
    );
}

pub fn assert_security_headers(label: &str, headers: &HeaderMap) {
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff"),
        "{label}: missing X-Content-Type-Options: nosniff"
    );
    assert!(
        headers.contains_key(header::CONTENT_SECURITY_POLICY),
        "{label}: missing Content-Security-Policy"
    );
}
