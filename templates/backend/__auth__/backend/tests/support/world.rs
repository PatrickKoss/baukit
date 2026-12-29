//! The router that the binary serves, on PostgreSQL, with an owner, a stranger and an OAuth client.

use std::{error::Error, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
};
use baukit_audit::PostgresActivityLog;
use baukit_auth::{AuthState, ProviderVerifier, client_grant::ManageUrl};
use baukit_config::BaukitConfig;
use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use baukit_data_subject::consent::ConsentService;
use baukit_ratelimit::{InMemoryRateLimitStore, SharedRateLimitStore};
use baukit_test::{FakeIdentityAccountDeleter, MockOidcServer};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

use super::{
    erasure::{ErasureFixture, erasure_fixture},
    sessions::{self, AUDIENCE},
};

use {{ context.app_crate }}_api::ApiPorts;
use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_bin::ApiDependencies;
use {{ context.app_crate }}_bin::ConsentConfig;
use {{ context.app_crate }}_bin::ProductActivityLabels;
use {{ context.app_crate }}_bin::ProductApiTokenStore;
use {{ context.app_crate }}_bin::ProductClientGrantStore;
use {{ context.app_crate }}_bin::ProductConfig;
use {{ context.app_crate }}_bin::ProductConsentStore;
use {{ context.app_crate }}_bin::ProductPendingActionStore;
use {{ context.app_crate }}_bin::ProductSelectableObjects;
use {{ context.app_crate }}_bin::compose_api;
use {{ context.app_crate }}_bin::consent_store;
use {{ context.app_crate }}_bin::product_activity;
use {{ context.app_crate }}_bin::product_credentials;
use {{ context.app_crate }}_bin::product_pending_actions;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub const OWNER: &str = "credential-owner";
pub const STRANGER: &str = "credential-stranger";
pub const AGENT: &str = "https://agent.example/client.json";
const WEB_ORIGIN: &str = "http://localhost:5173";
pub const MANAGE_URL: &str = "https://app.example/settings/permissions";
{% if context.mcp and context.auth_oidc %}pub const MCP_RESOURCE: &str = "http://localhost/mcp";
{% endif %}const ALL_SCOPES: &str = "items:read items:write items:delete";
const BODY_LIMIT: usize = 256 * 1024;
const LOCK_CHECKS: usize = 500;
const LOCK_CHECK_PAUSE: Duration = Duration::from_millis(20);

/// The adapters of the binary, with a fake in front of the identity provider's admin API.
pub enum DatabasePorts {}

impl ApiPorts for DatabasePorts {
    type Items = PostgresItemRepository;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
    type Users = PostgresUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = ProductConsentStore;
    type ApiTokens = ProductApiTokenStore;
    type ClientGrants = ProductClientGrantStore;
    type SelectableObjects = ProductSelectableObjects;
    type PendingActions = ProductPendingActionStore;
    type Activity = PostgresActivityLog;
    type ActivityLabels = ProductActivityLabels;
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Answer {
    pub fn code(&self) -> Option<&Value> {
        self.body.pointer("/error/code")
    }

    pub fn assert(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.body);
        assert_eq!(self.code(), Some(&json!(code)), "{}", self.body);
    }
}

pub struct World {
    pub router: Router,
    pub issuer: MockOidcServer,
    pub pool: PgPool,
    pub fixture: ErasureFixture,
}

impl World {
    pub async fn start() -> TestResult<Self> {
        let fixture = erasure_fixture().await?;
        let store = fixture.erasure.service.store().clone();
        let pool = store.pool().clone();
        let issuer = MockOidcServer::start().await?;
        let verifier = Arc::new(ProviderVerifier::from(sessions::verifier(&issuer).await?));
        let mut config = BaukitConfig::<ProductConfig>::default();
        config.product.auth.issuer = issuer.issuer().to_owned();
        AUDIENCE.clone_into(&mut config.product.auth.audience);
        config.product.auth.manage_url = Some(MANAGE_URL.to_owned());
        config.http.cors_allowed_origins = vec![WEB_ORIGIN.to_owned()];
{% if context.mcp and context.auth_oidc %}        config.product.mcp.enabled = true;
        config.product.mcp.issuer = issuer.issuer().to_owned();
        MCP_RESOURCE.clone_into(&mut config.product.mcp.resource_url);
        config.product.mcp.allowed_hosts = vec!["localhost".to_owned()];
{% endif %}        let repository = PostgresItemRepository::new(pool.clone());
        let items = ItemService::new(Arc::new(repository.clone()), SystemClock, OsSecretRng);
        let users = PostgresUserRepository::new(pool.clone(), store);
        let deps = ApiDependencies {
            session_keys: {{ context.app_crate }}_bin::browser_session_keys(
                pool.clone(),
                &config.product.data_keys,
                config.environment,
            )?,
            pool: pool.clone(),
            item_service: items.clone(),
            api_state: ApiState::<DatabasePorts> {
                items,
                credentials: product_credentials(&pool, &users)?,
                pending_actions: product_pending_actions(repository, ManageUrl::new(MANAGE_URL)?),
                users: UserService::new(Arc::new(users)),
                auth: AuthState::from_shared(Arc::clone(&verifier)),
                erasure: fixture.erasure.clone(),
                consent: ConsentService::new(
                    consent_store(pool.clone())?,
                    ConsentConfig::default().policy()?,
                ),
                activity: product_activity(&pool),
            },
            auth: Arc::clone(&verifier),
{% if context.mcp %}            verifier,
{% endif %}            rate_limit_store: Some(SharedRateLimitStore::new(InMemoryRateLimitStore::default())),
        };
        Ok(Self {
            router: compose_api(&config, &deps).await?.router,
            issuer,
            pool,
            fixture,
        })
    }

    /// The account row of `subject`.
    pub async fn account(&self, subject: &str) -> TestResult<Uuid> {
        Ok(
            sqlx::query_scalar("SELECT user_id FROM user_identities WHERE subject = $1")
                .bind(subject)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub fn session(&self, subject: &str) -> TestResult<String> {
        sessions::token(&self.issuer, subject)
    }

    pub fn agent(&self) -> TestResult<String> {
        sessions::agent_token(&self.issuer, OWNER, AGENT, AUDIENCE, ALL_SCOPES)
    }

    pub async fn send(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> TestResult<Answer> {
        send(self.router.clone(), token.to_owned(), method, path, body)
            .await
            .map_err(|error| -> Box<dyn Error> { error })
    }

    pub async fn get(&self, token: &str, path: &str) -> TestResult<Answer> {
        self.send(token, Method::GET, path, Value::Null).await
    }

    /// Creates an API token of the owner and returns its ID and its secret.
    pub async fn api_token(&self, permissions: &[&str]) -> TestResult<(String, String)> {
        let body = json!({ "name": "script", "permissions": permissions, "expiresInDays": 90 });
        let created = self
            .send(&self.session(OWNER)?, Method::POST, "/api-tokens", body)
            .await?;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        assert_eq!(
            created.headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-store"))
        );
        Ok((text(&created.body, "id")?, text(&created.body, "token")?))
    }

    /// Connects the agent with a first read and returns the ID of its grant.
    pub async fn connect(&self) -> TestResult<String> {
        let read = self.get(&self.agent()?, "/items").await?;
        assert_eq!(read.status, StatusCode::OK, "{}", read.body);
        let grants = self.get(&self.session(OWNER)?, "/agent-grants").await?;
        let grant = grants.body.get(0).ok_or("the agent has no grant")?;
        assert_eq!(grant["clientId"], AGENT);
        assert_eq!(grant["permissions"], json!(["items:read"]));
        text(grant, "id")
    }

    pub async fn allow(&self, grant: &str, permissions: &[&str]) -> TestResult<Answer> {
        let path = format!("/agent-grants/{grant}");
        let body = change(permissions);
        self.send(&self.session(OWNER)?, Method::PATCH, &path, body)
            .await
    }

    pub async fn count(&self, table: &str) -> TestResult<i64> {
        let query = format!("SELECT count(*) FROM {table}");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&self.pool)
            .await?)
    }

    /// Waits until `waiting` statements of this database stand in front of a lock.
    pub async fn blocked(&self, waiting: i64) -> TestResult {
        for _ in 0..LOCK_CHECKS {
            let found: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&self.pool)
            .await?;
            if found >= waiting {
                return Ok(());
            }
            tokio::time::sleep(LOCK_CHECK_PAUSE).await;
        }
        Err(format!("fewer than {waiting} statements wait for a lock").into())
    }

    /// Starts a write of `token`, holds it at its recheck while `revoke` is open, and commits the
    /// revoke first.
    pub async fn write_during(
        &self,
        token: String,
        revoke: &'static str,
        id: &str,
    ) -> TestResult<Answer> {
        let mut open = self.pool.begin().await?;
        sqlx::query(revoke)
            .bind(id.parse::<Uuid>()?)
            .execute(&mut *open)
            .await?;
        let body = json!({ "name": "late" });
        let write = send(self.router.clone(), token, Method::POST, "/items", body);
        let write = tokio::spawn(write);
        self.blocked(1).await?;
        open.commit().await?;
        write.await?.map_err(|error| -> Box<dyn Error> { error })
    }
{% if context.mcp and context.auth_oidc %}
    pub async fn list_tools(&self, token: &str) -> TestResult<Answer> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        self.send(token, Method::POST, "/mcp", body).await
    }
{% endif %}}

pub fn text(value: &Value, field: &str) -> TestResult<String> {
    let text = value.get(field).and_then(Value::as_str);
    Ok(text
        .ok_or_else(|| format!("no text in {field}"))?
        .to_owned())
}

pub fn change(permissions: &[&str]) -> Value {
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    json!({ "permissions": permissions, "expiresAt": expires_at.to_string() })
}

pub async fn send(
    router: Router,
    token: String,
    method: Method,
    path: &str,
    body: Value,
) -> Result<Answer, Box<dyn Error + Send + Sync>> {
    let body = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&body)?
    };
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .header("idempotency-key", "credential-erase-01")
        .extension(ConnectInfo(SocketAddr::from(([10, 11, 0, 1], 40_000))))
        .body(Body::from(body))?;
    let response = router.oneshot(request).await?;
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, BODY_LIMIT).await?;
    Ok(Answer {
        status: parts.status,
        headers: parts.headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    })
}
