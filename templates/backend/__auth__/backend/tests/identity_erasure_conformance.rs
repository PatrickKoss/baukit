use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use std::{error::Error, future::Future, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use baukit_auth::{
    AuthState,
    access::{AccessTable, Route},
    client_auth::ClientAuth,
};
use baukit_config::{Environment, HttpConfig, LiveSecret, Secret};
use baukit_data_subject::consent::{ConsentService, PostgresConsentStore};
use baukit_erasure::{
    ErasureHashKeys, ErasureService, ErasureState, IdentityDeletionHandler, IdentityRetention,
    NoAccountDeleter, PostgresErasureStore,
    test_support::{started_hash_keys, test_root_key},
};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use baukit_test::{
    FakeIdentityAccountDeleter, IdentityErasureAdapter, IdentityErasureRequest,
    IdentityErasureResponse, IdentityErasureRoutes, IdentityErasureSnapshot, InMemoryApiTokenStore,
    InMemoryClientGrantStore, MockOidcServer,
};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::support::{
    database,
    ports::{TestPendingActions, test_credentials, test_pending_actions},
    sessions::{self, AUDIENCE},
};

use {{ context.app_crate }}_api::ApiPorts;
use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::ErasureApi;
use {{ context.app_crate }}_api::access::ROUTES;
use {{ context.app_crate }}_api::access::access_table;
use {{ context.app_crate }}_api::openapi_document;
use {{ context.app_crate }}_api::router;
use {{ context.app_crate }}_bin::AuthConfig;
use {{ context.app_crate }}_bin::ConsentConfig;
use {{ context.app_crate }}_bin::identity_erasure;
use {{ context.app_crate }}_bin::profile_erasure;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_postgres::PostgresProfileErasure;
use {{ context.app_crate }}_postgres::PostgresUserRepository;
use {{ context.app_crate }}_services::ItemService;
use {{ context.app_crate }}_services::ServiceError;
use {{ context.app_crate }}_services::UserService;

/// Postgres repositories with a fake identity deleter.
enum DeletingPorts {}

impl ApiPorts for DeletingPorts {
    type Items = PostgresItemRepository;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
    type Users = PostgresUserRepository;
    type IdentityDeleter = Arc<FakeIdentityAccountDeleter>;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = PostgresConsentStore;
    type ApiTokens = InMemoryApiTokenStore;
    type ClientGrants = InMemoryClientGrantStore;
    type SelectableObjects = baukit_test::InMemorySelectableObjects;
    type PendingActions = TestPendingActions;
    type Activity = <crate::support::ports::InMemoryPorts as ApiPorts>::Activity;
    type ActivityLabels = <crate::support::ports::InMemoryPorts as ApiPorts>::ActivityLabels;
}

/// Postgres repositories in identity retain mode.
enum RetainingPorts {}

impl ApiPorts for RetainingPorts {
    type Items = PostgresItemRepository;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
    type Users = PostgresUserRepository;
    type IdentityDeleter = NoAccountDeleter;
    type ProductErasure = PostgresProfileErasure;
    type AuditEvents = baukit_audit::NoAuditEvents;
    type Consent = PostgresConsentStore;
    type ApiTokens = InMemoryApiTokenStore;
    type ClientGrants = InMemoryClientGrantStore;
    type SelectableObjects = baukit_test::InMemorySelectableObjects;
    type PendingActions = TestPendingActions;
    type Activity = <crate::support::ports::InMemoryPorts as ApiPorts>::Activity;
    type ActivityLabels = <crate::support::ports::InMemoryPorts as ApiPorts>::ActivityLabels;
}
type TestError = Box<dyn Error + Send + Sync>;

async fn adapter_result<T>(
    future: impl Future<Output = Result<T, TestError>>,
) -> Result<T, std::io::Error> {
    future.await.map_err(std::io::Error::other)
}

struct EndpointAdapter {
    pool: PgPool,
    issuer: MockOidcServer,
    store: PostgresErasureStore,
    app: Option<Router>,
    handler: Option<IdentityDeletionHandler<Arc<FakeIdentityAccountDeleter>>>,
    subject: String,
    prefix: &'static str,
}
impl EndpointAdapter {
    async fn send(
        &self,
        subject: &str,
        method: &str,
        path: &str,
        key: Option<&str>,
    ) -> Result<IdentityErasureResponse, TestError> {
        self.request_with_authenticated_at(subject, method, path, key, None)
            .await
    }

    async fn request_with_authenticated_at(
        &self,
        subject: &str,
        method: &str,
        path: &str,
        key: Option<&str>,
        authenticated_at: Option<jiff::Timestamp>,
    ) -> Result<IdentityErasureResponse, TestError> {
        let mut claims = self
            .issuer
            .claims(subject, AUDIENCE, Duration::from_secs(60))?
            .claim("azp", sessions::OWN_CLIENT);
        if let Some(time) = authenticated_at {
            claims = claims.claim("auth_time", time.as_second());
        }
        let token = self.issuer.mint(&claims)?;
        let mut request = Request::builder()
            .method(method)
            .uri(format!("{}{}", self.prefix, path))
            .header(
                header::AUTHORIZATION,
                baukit_test::authorization_header(&token)?,
            );
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        let response = self
            .app
            .as_ref()
            .ok_or("router not seeded")?
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?;
        let status = response.status().as_u16();
        if status == 202 {
            assert!(response.headers().contains_key(header::LOCATION));
        }
        let body = serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await?)?;
        Ok(IdentityErasureResponse { status, body })
    }
}
impl IdentityErasureAdapter for EndpointAdapter {
    type Error = std::io::Error;
    fn seed<'a>(
        &'a mut self,
        subject: &'a str,
        fake: Arc<FakeIdentityAccountDeleter>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'a {
        adapter_result(async move {
            let users = UserService::new(Arc::new(PostgresUserRepository::new(
                self.pool.clone(),
                self.store.clone(),
            )));
            users.resolve_subject(subject, None).await?;
            let verifier = sessions::verifier(&self.issuer)
                .await
                .map_err(|error| error.to_string())?;
            let service = ErasureService::new(
                self.store.clone(),
                IdentityRetention::Delete {
                    deleter: Arc::<FakeIdentityAccountDeleter>::clone(&fake),
                    provider_id: "keycloak".into(),
                    inline_timeout: Duration::from_secs(1),
                    max_attempts: 3,
                },
            )?;
            self.handler = Some(IdentityDeletionHandler::new(
                self.store.clone(),
                "keycloak".into(),
                fake,
            ));
            let app = router(
                ApiState::<DeletingPorts> {
                    items: ItemService::new(
                        Arc::new(PostgresItemRepository::new(self.pool.clone())),
                        SystemClock,
                        OsSecretRng,
                    ),
                    users,
                    auth: AuthState::new(verifier.into()),
                    erasure: ErasureApi {
                        service,
                        product: Arc::new(profile_erasure(self.pool.clone())?),
                    },
                    consent: ConsentService::new(
                        PostgresConsentStore::new(self.pool.clone()),
                        ConsentConfig::default().policy()?,
                    ),
                    credentials: test_credentials().map_err(|error| error.to_string())?,
                    pending_actions: test_pending_actions().map_err(|error| error.to_string())?,
                    activity: crate::support::ports::test_activity(),
                },
                access_table_under(self.prefix)?,
                &HttpConfig::default(),
                baukit_config::Environment::Local,
            )?;
            self.app = Some(if self.prefix.is_empty() {
                app
            } else {
                Router::new().nest(self.prefix, app)
            });
            subject.clone_into(&mut self.subject);
            Ok(())
        })
    }
    fn request<'a>(
        &'a self,
        subject: &'a str,
        request: IdentityErasureRequest<'a>,
    ) -> impl Future<Output = Result<IdentityErasureResponse, Self::Error>> + Send + 'a {
        adapter_result(self.send(
            subject,
            request.method,
            request.path,
            request.idempotency_key,
        ))
    }
    fn snapshot<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Future<Output = Result<IdentityErasureSnapshot, Self::Error>> + Send + 'a {
        adapter_result(async move {
            let (product_rows, identity_jobs): (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM user_identities WHERE subject = $1), (SELECT count(*) FROM job_outbox WHERE payload->>'subject' = $1)")
                .bind(subject).fetch_one(&self.pool).await?;
            let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_operations WHERE response::text LIKE '%' || $1 || '%'").bind(subject).fetch_one(&self.pool).await?;
            Ok(IdentityErasureSnapshot {
                product_rows: u64::try_from(product_rows)?,
                identity_jobs: u64::try_from(identity_jobs)?,
                raw_subject_rows: u64::try_from(product_rows + identity_jobs + receipts)?,
                fenced: self.store.is_fenced(subject, None).await?,
            })
        })
    }
    fn run_worker(&self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        adapter_result(async move {
            let operation: Uuid = sqlx::query_scalar(
                "SELECT id FROM erasure_operations WHERE subject_hash = ANY($1)",
            )
            .bind(self.store.subject_hashes(&self.subject).await?)
            .fetch_one(&self.pool)
            .await?;
            let runner = WorkerRunner::new(
                Arc::new(PostgresJobStore::new(self.pool.clone())),
                Arc::new(self.handler.clone().ok_or("handler not seeded")?),
                WorkerConfig {
                    queue: "identity-erasure",
                    concurrency: 1,
                    poll_interval: Duration::from_millis(10),
                    ..WorkerConfig::default()
                },
            )?;
            let shutdown = ShutdownToken::new(Duration::from_secs(1));
            let task = tokio::spawn(runner.run(shutdown.clone()));
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if self
                        .store
                        .status(&self.subject, operation)
                        .await?
                        .is_some_and(|receipt| receipt.status == ErasureState::Completed)
                    {
                        break Ok::<_, baukit_erasure::ErasureError>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            shutdown.trigger();
            task.await??;
            result??;
            Ok(())
        })
    }
}

/// The rules of a product that nests its router, whose paths then start with `prefix`.
fn access_table_under(prefix: &str) -> Result<AccessTable, TestError> {
    if prefix.is_empty() {
        return Ok(access_table()?);
    }
    let routes: Vec<Route> = ROUTES
        .iter()
        .map(|(method, path, access)| {
            let path: &'static str = format!("{prefix}{path}").leak();
            (method.clone(), path, *access)
        })
        .collect();
    let mut document = openapi_document();
    document.paths.paths.clear();
    Ok(AccessTable::new(&routes, &document)?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn endpoint_identity_erasure_conforms() -> Result<(), TestError> {
    let (_fixture, pool) = database::start().await?;
    let mut adapter = EndpointAdapter {
        store: PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?),
        pool,
        issuer: MockOidcServer::start().await?,
        app: None,
        handler: None,
        subject: String::new(),
        prefix: "",
    };
    baukit_test::check_identity_erasure_conformance(
        &mut adapter,
        &IdentityErasureRoutes::default(),
        "erasure-subject",
        "other-subject",
    )
    .await?;
    adapter.prefix = "/api";
    baukit_test::check_identity_erasure_conformance(
        &mut adapter,
        &IdentityErasureRoutes::default(),
        "nested-erasure-subject",
        "nested-other-subject",
    )
    .await?;
    for key in [None, Some("short"), Some("contains a space in the key")] {
        let response = adapter.send("new-subject", "DELETE", "/me", key).await?;
        assert_eq!(response.status, 400);
        assert_eq!(
            response.body["error"]["code"],
            "erasure_idempotency_key_invalid"
        );
    }
    let response = adapter
        .send("erasure-subject", "GET", "/items", None)
        .await?;
    assert_eq!(response.status, 401);
    assert_eq!(response.body["error"]["code"], "profile_erased");
    let response = adapter.send("erasure-subject", "GET", "/me", None).await?;
    assert_eq!(response.status, 401);
    assert_eq!(response.body["error"]["code"], "profile_erased");
    let token =
        sessions::token(&adapter.issuer, "erasure-subject").map_err(|error| error.to_string())?;
    let response = adapter
        .app
        .as_ref()
        .ok_or("router not seeded")?
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/missing-route")
                .header(
                    header::AUTHORIZATION,
                    baukit_test::authorization_header(&token)?,
                )
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    let users = UserService::new(Arc::new(PostgresUserRepository::new(
        adapter.pool.clone(),
        adapter.store.clone(),
    )));
    assert!(matches!(
        users.resolve_subject("erasure-subject", None).await,
        Err(ServiceError::Repository(RepositoryError::ProfileErased))
    ));
    adapter.pool.close().await;
    Ok(())
}

#[tokio::test]
async fn identity_configuration_requires_production_secrets_and_https() -> Result<(), TestError> {
    let pool = PgPool::connect_lazy("postgres://postgres:postgres@localhost/configuration-test")?;
    let mut config = AuthConfig::default();
    let erasure = |config: &AuthConfig, environment| {
        let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
        identity_erasure(pool.clone(), config, environment, keys)
    };
    assert_eq!(
        erasure(&config, Environment::Local).is_ok(),
        config.provider == {{ context.app_crate }}_bin::AuthProvider::Oidc
    );
    config.identity_admin_base_url = "https://keycloak.example.test".into();
    assert!(erasure(&config, Environment::Production).is_err());
    let secret = LiveSecret::fixed(Secret::new("configured-client-secret".into()));
    config.identity_admin_client_secret = Some(secret.clone());
    config.identity_admin_client_auth = Some(ClientAuth::ClientSecretBasic {
        client_secret: secret,
    });
    assert!(erasure(&config, Environment::Production).is_ok());
    config.identity_admin_base_url = "http://keycloak.example.test".into();
    assert!(erasure(&config, Environment::Production).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn retained_identity_reonboards_with_a_new_profile_and_rejects_old_sessions()
-> Result<(), TestError> {
    let (_fixture, adapter) = retaining_adapter().await?;
    let original = adapter
        .send("returning-subject", "GET", "/me", None)
        .await?;
    assert_eq!(original.status, 200);
    let erased = adapter
        .send(
            "returning-subject",
            "DELETE",
            "/me",
            Some("reonboard-first-key-01"),
        )
        .await?;
    assert_eq!(erased.status, 200);
    let fence: jiff_sqlx::Timestamp =
        sqlx::query_scalar("SELECT erased_at FROM erasure_fences WHERE subject_hash = ANY($1)")
            .bind(adapter.store.subject_hashes("returning-subject").await?)
            .fetch_one(&adapter.pool)
            .await?;
    let fence = fence.to_jiff();
    let old = jiff::Timestamp::from_second(fence.as_second()).map_err(|_| "old login timestamp")?;
    for authenticated_at in [None, Some(old)] {
        let response = adapter
            .request_with_authenticated_at(
                "returning-subject",
                "GET",
                "/me",
                None,
                authenticated_at,
            )
            .await?;
        assert_eq!(response.status, 401);
        assert_eq!(response.body["error"]["code"], "profile_erased");
    }
    let fresh =
        jiff::Timestamp::from_second(fence.as_second() + 1).map_err(|_| "fresh login timestamp")?;
    let until_fresh = jiff::Timestamp::now().duration_until(fresh);
    tokio::time::sleep(until_fresh.try_into().unwrap_or_default()).await;
    let onboarded = adapter
        .request_with_authenticated_at("returning-subject", "GET", "/me", None, Some(fresh))
        .await?;
    assert_eq!(onboarded.status, 200);
    assert_ne!(onboarded.body["id"], original.body["id"]);
    assert_eq!(onboarded.body["subject"], original.body["subject"]);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM user_identities WHERE subject = $1")
        .bind("returning-subject")
        .fetch_one(&adapter.pool)
        .await?;
    assert_eq!(rows, 1);
    let replay = adapter
        .request_with_authenticated_at(
            "returning-subject",
            "DELETE",
            "/me",
            Some("reonboard-first-key-01"),
            Some(fresh),
        )
        .await?;
    assert_eq!(replay.body, erased.body);
    let same_profile = adapter
        .request_with_authenticated_at("returning-subject", "GET", "/me", None, Some(fresh))
        .await?;
    assert_eq!(same_profile.body, onboarded.body);
    adapter.pool.close().await;
    Ok(())
}

async fn retaining_adapter()
-> Result<(baukit_test::PostgresTestContainer, EndpointAdapter), TestError> {
    let (fixture, pool) = database::start().await?;
    let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
    let issuer = MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer)
        .await
        .map_err(|error| error.to_string())?;
    let service =
        ErasureService::new(store.clone(), IdentityRetention::<NoAccountDeleter>::Retain)?;
    let app = router(
        ApiState::<RetainingPorts> {
            items: ItemService::new(
                Arc::new(PostgresItemRepository::new(pool.clone())),
                SystemClock,
                OsSecretRng,
            ),
            users: UserService::new(Arc::new(PostgresUserRepository::new(
                pool.clone(),
                store.clone(),
            ))),
            auth: AuthState::new(verifier.into()),
            erasure: ErasureApi {
                service,
                product: Arc::new(profile_erasure(pool.clone())?),
            },
            consent: ConsentService::new(
                PostgresConsentStore::new(pool.clone()),
                ConsentConfig::default().policy()?,
            ),
            credentials: test_credentials().map_err(|error| error.to_string())?,
            pending_actions: test_pending_actions().map_err(|error| error.to_string())?,
            activity: crate::support::ports::test_activity(),
        },
        access_table()?,
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let adapter = EndpointAdapter {
        pool,
        issuer,
        store,
        app: Some(app),
        handler: None,
        subject: String::new(),
        prefix: "",
    };
    Ok((fixture, adapter))
}
