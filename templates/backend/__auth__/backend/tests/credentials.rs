//! API tokens and connected OAuth clients on PostgreSQL, through the router that the binary serves.

use std::{error::Error, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header},
};
use baukit_auth::{AuthState, ProviderVerifier};
use baukit_config::BaukitConfig;
use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use baukit_ratelimit::{InMemoryRateLimitStore, SharedRateLimitStore};
use baukit_test::{FakeIdentityAccountDeleter, MockOidcServer};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::support::{
    erasure::{ErasureFixture, erasure_fixture},
    ports::test_consent,
    sessions::{self, AUDIENCE},
};

use {{ context.app_crate }}_api::ApiPorts;
use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_bin::ApiDependencies;
use {{ context.app_crate }}_bin::ProductApiTokenStore;
use {{ context.app_crate }}_bin::ProductClientGrantStore;
use {{ context.app_crate }}_bin::ProductConfig;
use {{ context.app_crate }}_bin::compose_api;
use {{ context.app_crate }}_bin::product_credentials;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::UserService;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const OWNER: &str = "credential-owner";
const STRANGER: &str = "credential-stranger";
const AGENT: &str = "https://agent.example/client.json";
const WEB_ORIGIN: &str = "http://localhost:5173";
const MANAGE_URL: &str = "https://app.example/settings/permissions";
{% if context.mcp and context.auth_oidc %}const MCP_RESOURCE: &str = "http://localhost/mcp";
{% endif %}const ALL_SCOPES: &str = "items:read items:write items:delete";
const BODY_LIMIT: usize = 256 * 1024;
const LOCK_CHECKS: usize = 500;
const LOCK_CHECK_PAUSE: Duration = Duration::from_millis(20);

/// The adapters of the binary, with a fake in front of the identity provider's admin API.
enum DatabasePorts {}

impl ApiPorts for DatabasePorts {
    type Items = PostgresItemRepository;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
    type Users = PostgresUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = baukit_data_subject::consent::InMemoryConsentStore;
    type ApiTokens = ProductApiTokenStore;
    type ClientGrants = ProductClientGrantStore;
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn code(&self) -> Option<&Value> {
        self.body.pointer("/error/code")
    }

    fn assert(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.body);
        assert_eq!(self.code(), Some(&json!(code)), "{}", self.body);
    }
}

struct World {
    router: Router,
    issuer: MockOidcServer,
    pool: PgPool,
    _fixture: ErasureFixture,
}

impl World {
    async fn start() -> TestResult<Self> {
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
{% endif %}        let items = ItemService::new(
            Arc::new(PostgresItemRepository::new(pool.clone())),
            SystemClock,
            OsSecretRng,
        );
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
                users: UserService::new(Arc::new(users)),
                auth: AuthState::from_shared(Arc::clone(&verifier)),
                erasure: fixture.erasure.clone(),
                consent: test_consent()?,
            },
            auth: Arc::clone(&verifier),
{% if context.mcp %}            verifier,
{% endif %}            rate_limit_store: Some(SharedRateLimitStore::new(InMemoryRateLimitStore::default())),
        };
        Ok(Self {
            router: compose_api(&config, &deps).await?.router,
            issuer,
            pool,
            _fixture: fixture,
        })
    }

    fn session(&self, subject: &str) -> TestResult<String> {
        sessions::token(&self.issuer, subject)
    }

    fn agent(&self) -> TestResult<String> {
        sessions::agent_token(&self.issuer, OWNER, AGENT, AUDIENCE, ALL_SCOPES)
    }

    async fn send(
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

    async fn get(&self, token: &str, path: &str) -> TestResult<Answer> {
        self.send(token, Method::GET, path, Value::Null).await
    }

    /// Creates an API token of the owner and returns its ID and its secret.
    async fn api_token(&self, permissions: &[&str]) -> TestResult<(String, String)> {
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
    async fn connect(&self) -> TestResult<String> {
        let read = self.get(&self.agent()?, "/items").await?;
        assert_eq!(read.status, StatusCode::OK, "{}", read.body);
        let grants = self.get(&self.session(OWNER)?, "/agent-grants").await?;
        let grant = grants.body.get(0).ok_or("the agent has no grant")?;
        assert_eq!(grant["clientId"], AGENT);
        assert_eq!(grant["permissions"], json!(["items:read"]));
        text(grant, "id")
    }

    async fn allow(&self, grant: &str, permissions: &[&str]) -> TestResult<Answer> {
        let path = format!("/agent-grants/{grant}");
        let body = change(permissions);
        self.send(&self.session(OWNER)?, Method::PATCH, &path, body)
            .await
    }

    async fn count(&self, table: &str) -> TestResult<i64> {
        let query = format!("SELECT count(*) FROM {table}");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&self.pool)
            .await?)
    }

    /// Waits until `waiting` statements stand in front of a lock.
    async fn blocked(&self, waiting: i64) -> TestResult {
        for _ in 0..LOCK_CHECKS {
            let found: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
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
    async fn write_during(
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
    async fn list_tools(&self, token: &str) -> TestResult<Answer> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        self.send(token, Method::POST, "/mcp", body).await
    }
{% endif %}}

fn text(value: &Value, field: &str) -> TestResult<String> {
    let text = value.get(field).and_then(Value::as_str);
    Ok(text
        .ok_or_else(|| format!("no text in {field}"))?
        .to_owned())
}

fn change(permissions: &[&str]) -> Value {
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    json!({ "permissions": permissions, "expiresAt": expires_at.to_string() })
}

/// Every route that manages credentials, with `id` in place of the ID.
fn credential_requests(id: &str) -> Vec<(Method, String, Value)> {
    let token = json!({ "name": "more", "permissions": ["items:read"], "expiresInDays": 1 });
    let mut requests = vec![
        (Method::GET, "/permissions".to_owned(), Value::Null),
        (Method::GET, "/api-tokens".to_owned(), Value::Null),
        (Method::POST, "/api-tokens".to_owned(), token),
        (Method::GET, "/agent-grants".to_owned(), Value::Null),
    ];
    requests.extend(id_requests(id, id));
    requests
}

fn id_requests(token: &str, grant: &str) -> [(Method, String, Value); 4] {
    let grant = format!("/agent-grants/{grant}");
    [
        (Method::DELETE, format!("/api-tokens/{token}"), Value::Null),
        (Method::PATCH, grant.clone(), change(&["items:write"])),
        (Method::POST, format!("{grant}/reconnect"), Value::Null),
        (Method::DELETE, grant, Value::Null),
    ]
}

async fn send(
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

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_api_token_does_what_it_may_until_it_is_revoked() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let (id, secret) = world.api_token(&["items:read"]).await?;

    let read = world.get(&secret, "/items").await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let body = json!({ "name": "forbidden" });
    let write = world.send(&secret, Method::POST, "/items", body).await?;
    write.assert(StatusCode::FORBIDDEN, "permission_denied");
    for (method, path, body) in credential_requests(&id) {
        let answer = world.send(&secret, method, &path, body).await?;
        answer.assert(StatusCode::FORBIDDEN, "permission_denied");
    }

    for path in ["/api-tokens", "/me/export"] {
        let answer = world.get(&session, path).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert!(answer.body.to_string().contains(&id), "{path}");
        assert!(!answer.body.to_string().contains(&secret), "{path}");
    }

    let path = format!("/api-tokens/{id}");
    let revoked = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    let after = world.get(&secret, "/items").await?;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED, "{}", after.body);
    let again = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    again.assert(StatusCode::NOT_FOUND, "api_token_not_found");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_oauth_client_does_what_its_grant_allows_until_it_is_revoked() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let agent = world.agent()?;
    let grant = world.connect().await?;
    for (method, path, body) in credential_requests(&grant) {
        let answer = world.send(&agent, method, &path, body).await?;
        answer.assert(StatusCode::FORBIDDEN, "permission_denied");
    }

    let item = json!({ "name": "from the agent" });
    let refused = world
        .send(&agent, Method::POST, "/items", item.clone())
        .await?;
    refused.assert(StatusCode::FORBIDDEN, "grant_required");
    let details = &refused.body["error"]["details"];
    assert_eq!(details["missing"], json!(["items:write"]));
    assert_eq!(details["manageUrl"], MANAGE_URL);

    let changed = world.allow(&grant, &["items:read", "items:write"]).await?;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let written = world.send(&agent, Method::POST, "/items", item).await?;
    assert_eq!(written.status, StatusCode::CREATED, "{}", written.body);
{% if context.mcp and context.auth_oidc %}    let mcp_agent = sessions::agent_token(&world.issuer, OWNER, AGENT, MCP_RESOURCE, "items:read")?;
    let tools = world.list_tools(&mcp_agent).await?;
    assert_eq!(tools.body["result"]["tools"][0]["name"], "list_items");
{% endif %}
    let path = format!("/agent-grants/{grant}");
    let revoked = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    let after = world.get(&agent, "/items").await?;
    after.assert(StatusCode::FORBIDDEN, "grant_required");
{% if context.mcp and context.auth_oidc %}    let after = world.list_tools(&mcp_agent).await?;
    assert_eq!(after.status, StatusCode::FORBIDDEN, "{}", after.body);
    assert!(
        after.body.to_string().contains(MANAGE_URL),
        "{}",
        after.body
    );
{% endif %}
    let path = format!("{path}/reconnect");
    let reconnected = world
        .send(&session, Method::POST, &path, Value::Null)
        .await?;
    assert_eq!(reconnected.status, StatusCode::OK, "{}", reconnected.body);
    assert_ne!(reconnected.body["id"], json!(grant));
    assert_eq!(reconnected.body["permissions"], json!(["items:read"]));
    assert_eq!(world.get(&agent, "/items").await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn credentials_of_another_account_answer_like_an_unused_id() -> TestResult {
    let world = World::start().await?;
    let (token, _) = world.api_token(&["items:read"]).await?;
    let grant = world.connect().await?;
    let stranger = world.session(STRANGER)?;
    let unused = Uuid::now_v7().to_string();
    let foreign = id_requests(&token, &grant);
    for ((method, path, body), (_, unused, _)) in
        foreign.into_iter().zip(id_requests(&unused, &unused))
    {
        let answer = world
            .send(&stranger, method.clone(), &path, body.clone())
            .await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{method} {path}");
        let unused = world.send(&stranger, method, &unused, body).await?;
        assert_eq!(answer.code(), unused.code(), "{path}");
        assert_eq!(answer.status, unused.status, "{path}");
    }
    for path in ["/api-tokens", "/agent-grants"] {
        assert_eq!(world.get(&stranger, path).await?.body, json!([]), "{path}");
        let own = world.get(&world.session(OWNER)?, path).await?;
        assert_eq!(own.body[0]["active"], true, "{path}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_request_outside_the_bounds_says_what_is_wrong() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let grant = world.connect().await?;
    let token = |permission: &str, days: i64| json!({ "name": "script", "permissions": [permission], "expiresInDays": days });
    for days in [0, 366] {
        let body = token("items:read", days);
        let answer = world
            .send(&session, Method::POST, "/api-tokens", body)
            .await?;
        answer.assert(StatusCode::BAD_REQUEST, "validation_failed");
        let details = &answer.body["error"]["details"];
        assert!(details["expiresInDays"].is_string(), "{details}");
    }
    let unknown = [
        world
            .send(
                &session,
                Method::POST,
                "/api-tokens",
                token("notes:read", 1),
            )
            .await?,
        world.allow(&grant, &["items:read", "notes:read"]).await?,
    ];
    for answer in unknown {
        answer.assert(StatusCode::BAD_REQUEST, "unknown_permission");
        let details = &answer.body["error"]["details"];
        assert_eq!(details["permissions"], json!(["notes:read"]));
    }
    let limit = 20;
    for _ in 0..limit {
        world.api_token(&["items:read"]).await?;
    }
    let body = token("items:read", 1);
    let answer = world
        .send(&session, Method::POST, "/api-tokens", body)
        .await?;
    answer.assert(StatusCode::CONFLICT, "api_token_limit_reached");
    assert_eq!(answer.body["error"]["details"]["limit"], limit);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_write_that_waits_for_a_revoke_changes_nothing() -> TestResult {
    let world = World::start().await?;
    let (token, secret) = world.api_token(&["items:read", "items:write"]).await?;
    assert_eq!(world.get(&secret, "/items").await?.status, StatusCode::OK);
    let revoke = "UPDATE api_tokens SET revoked_at = now() WHERE id = $1";
    let answer = world.write_during(secret, revoke, &token).await?;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{}", answer.body);

    let grant = world.connect().await?;
    world.allow(&grant, &["items:read", "items:write"]).await?;
    let revoke = "UPDATE client_grants SET revoked_at = now() WHERE id = $1";
    let answer = world.write_during(world.agent()?, revoke, &grant).await?;
    answer.assert(StatusCode::FORBIDDEN, "grant_required");

    assert_eq!(world.count("items").await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_during_a_write_finishes_and_leaves_no_credential() -> TestResult {
    let world = World::start().await?;
    let (_, secret) = world.api_token(&["items:read", "items:write"]).await?;
    world.connect().await?;
    let body = json!({ "name": "first" });
    let first = world.send(&secret, Method::POST, "/items", body).await?;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);

    let mut held = world.pool.begin().await?;
    sqlx::query("SELECT 1 FROM sync_revisions FOR UPDATE")
        .execute(&mut *held)
        .await?;
    let body = json!({ "name": "second" });
    let write = send(
        world.router.clone(),
        secret.clone(),
        Method::POST,
        "/items",
        body,
    );
    let write = tokio::spawn(write);
    world.blocked(1).await?;
    let erase = send(
        world.router.clone(),
        world.session(OWNER)?,
        Method::DELETE,
        "/me",
        Value::Null,
    );
    let erase = tokio::spawn(erase);
    world.blocked(2).await?;
    held.commit().await?;

    let written = write.await?.map_err(|error| error.to_string())?;
    assert_eq!(written.status, StatusCode::CREATED, "{}", written.body);
    let erased = erase.await?.map_err(|error| error.to_string())?;
    assert!(erased.status.is_success(), "{}", erased.body);
    for table in ["items", "api_tokens", "client_grants", "user_identities"] {
        assert_eq!(world.count(table).await?, 0, "{table}");
    }
    let after = world.get(&secret, "/items").await?;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED, "{}", after.body);
    let agent = world.get(&world.agent()?, "/items").await?;
    assert!(agent.status.is_client_error(), "{}", agent.body);
    assert_eq!(world.count("client_grants").await?, 0);
    Ok(())
}
