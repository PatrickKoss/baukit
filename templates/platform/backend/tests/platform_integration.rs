use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};

use axum::{
    Json, Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Request, StatusCode},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_config::{Secret, Validate};
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;
use baukit_suite::platform::{EntitlementSource, EntitlementSourceError, PostgresEntitlementCache};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use tower::ServiceExt;

use {{ context.app_crate }}_api::HubTicketSource;
{% if not context.worker %}use {{ context.app_crate }}_bin::platform::purge_receipts;
{% endif %}use {{ context.app_crate }}_bin::{
    ProductConfig, RateLimits,
    platform::{PlatformServices, compose},
};

const SUBJECT: &str = "suite|person-123";
const PRODUCT: &str = "{{ context.app_crate }}";
const SECRET: &str = "fixture-receiver-secret";

struct Hub {
    base: String,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn hub() -> Result<Hub, Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let key = SigningKey::from_bytes(&[19; 32]);
    let jwks = json!({"keys": [{"kid": "fixture", "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "x": URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes())}]});
    let issuer = base.clone();
    let app = Router::new()
        .route("/keys", get(move || async move { Json(jwks) }))
        .route(
            "/tickets",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let issuer = issuer.clone();
                let key = key.clone();
                async move { issue_ticket(&headers, &body, &issuer, &key).map(Json) }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(Hub { base, task })
}

fn issue_ticket(
    headers: &HeaderMap,
    body: &Value,
    issuer: &str,
    key: &SigningKey,
) -> Result<Value, StatusCode> {
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    if authorization != Some("Bearer fixture-service-token")
        || body.get("productId").and_then(Value::as_str) != Some(PRODUCT)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let requested = body
        .get("suiteSubject")
        .and_then(Value::as_str)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let subject = if requested == "suite|misbound" {
        "suite|another"
    } else {
        requested
    };
    let now = jiff::Timestamp::now().as_second();
    let claims = json!({"iss": issuer, "sub": subject, "aud": PRODUCT,
        "tier": "paid", "features": ["export"], "rev": 7, "iat": now, "exp": now + 3600});
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"fixture","typ":"JWT"}"#);
    let claims = serde_json::to_vec(&claims).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims));
    let signature = URL_SAFE_NO_PAD.encode(key.sign(input.as_bytes()).to_bytes());
    Ok(json!({"ticket": format!("{input}.{signature}")}))
}

fn settings(base: &str) -> ProductConfig {
    let mut config = ProductConfig::default();
    config.platform.hub_issuer = Some(base.into());
    config.platform.jwks_url = Some(format!("{base}/keys"));
    config.platform.product_id = PRODUCT.into();
    config.platform.source_app = "identity_hub".into();
    config.platform.receiver_secret = Some(Secret::new(SECRET.into()));
    config.platform_hub.ticket_url = Some(format!("{base}/tickets"));
    config.platform_hub.service_token = Some(Secret::new("fixture-service-token".into()));
    config.platform_hub.allow_local_http = true;
    config
}

fn request(body: &str, secret: &str) -> Result<Request<Body>, axum::http::Error> {
    let now = jiff::Timestamp::now().as_second();
    Request::post("/platform/inbound")
        .header("content-type", "application/json")
        .header("x-suite-source", "identity_hub")
        .header("x-suite-timestamp", now.to_string())
        .header("x-suite-delivery-id", "fixture-attempt")
        .header(
            "x-suite-signature",
            sign_webhook_hmac_sha256(secret.as_bytes(), now, "fixture-attempt", body.as_bytes()),
        )
        .extension(ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 40_000))))
        .body(Body::from(body.to_owned()))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn signed_fixture_event_reads_entitlements_and_retains_receipts() -> Result<(), Box<dyn Error>>
{
{% if context.auth_enabled %}    use baukit_suite::platform::EntitlementCache;
{% endif %}    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let fixture = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = fixture.owner_connection_url().ok_or("missing owner URL")?;
    let pool = sqlx::PgPool::connect(owner_url).await?;
    let hub = hub().await?;
    let config = settings(&hub.base);
    config.validate()?;
    let services = compose(pool.clone(), &config)?;
    let mut event: Value = serde_json::from_str(include_str!("fixtures/platform-event.json"))?;
    let occurred_at = jiff::Timestamp::now().round(jiff::Unit::Second)?;
    event["occurredAt"] = json!(occurred_at.to_string());
    let body = serde_json::to_string(&event)?;
    let response = services
        .router
        .clone()
        .oneshot(request(&body, "wrong")?)
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for _ in 0..2 {
        let response = services
            .router
            .clone()
            .oneshot(request(&body, SECRET)?)
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    event["eventId"] = json!("platform-fixture-erasure");
    event["type"] = json!("identity_hub.account.erasure_requested");
    event["payload"] =
        json!({"suiteSubject": SUBJECT, "erasureId": "018f1234-5678-7abc-8def-012345678901"});
    let erasure = serde_json::to_string(&event)?;
    let response = services
        .router
        .clone()
        .oneshot(request(&erasure, SECRET)?)
        .await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let cache = PostgresEntitlementCache::new(pool.clone());
    let now = jiff::Timestamp::now().as_second();
    assert_verified_entitlements(&cache, &services, now).await?;
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_inbound_receipts")
        .fetch_one(&pool)
        .await?;
    assert_eq!(receipts, 1);
    sqlx::query("INSERT INTO platform_inbound_receipts(event_id,body_hash,received_at) VALUES('old',decode(repeat('00',32),'hex'),now()-interval '31 days'),('recent',decode(repeat('00',32),'hex'),now()-interval '29 days')").execute(&pool).await?;
{% if context.worker %}    run_receipt_purge(pool.clone()).await?;
{% else %}    assert_eq!(purge_receipts(pool.clone()).await?, 1);
{% endif %}    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_inbound_receipts")
        .fetch_one(&pool)
        .await?;
    assert_eq!(receipts, 2);
{% if context.auth_enabled %}    use baukit_erasure::ProductErasure;
    let mut tx = pool.begin().await?;
    {{ context.app_crate }}_postgres::PostgresProfileErasure
        .erase(&mut tx, SUBJECT)
        .await?;
    tx.rollback().await?;
    assert_eq!(cache.revision(SUBJECT, PRODUCT).await?, 7);
    let mut tx = pool.begin().await?;
    {{ context.app_crate }}_postgres::PostgresProfileErasure
        .erase(&mut tx, SUBJECT)
        .await?;
    tx.commit().await?;
    assert_eq!(cache.revision(SUBJECT, PRODUCT).await?, 0);
    assert!(cache.get(SUBJECT, PRODUCT, now).await?.is_none());
{% endif %}    pool.close().await;
    Ok(())
}

async fn assert_verified_entitlements(
    cache: &PostgresEntitlementCache,
    services: &PlatformServices,
    now: i64,
) -> Result<(), Box<dyn Error>> {
    use baukit_suite::platform::EntitlementCache;
    let cached = cache
        .get(SUBJECT, PRODUCT, now)
        .await?
        .ok_or("snapshot missing")?;
    assert_eq!(cached.revision, 7);
    assert!(
        services
            .entitlements
            .has_entitlement(SUBJECT, "export", now)
            .await?
    );
    // A miss exercises the same verified ticket source through the read API.
    assert!(
        services
            .entitlements
            .has_tier("suite|another", "paid", now)
            .await?
    );
    Ok(())
}{% if context.worker %}

async fn run_receipt_purge(pool: sqlx::PgPool) -> Result<(), Box<dyn Error>> {
    use baukit_jobs::{FixedUtcInterval, PostgresJobStore, WorkerConfig, WorkerRunner};
    use baukit_runtime::ShutdownToken;
    use {{ context.app_crate }}_worker::retention::{PURGE_JOB_TYPE, RetentionJobHandler};
    use std::time::Duration;

    let now = jiff::Timestamp::now();
    let interval = FixedUtcInterval::new(Duration::from_secs(24 * 60 * 60))?;
    let slot = interval.slot_at(now)?;
    let handler = Arc::new(RetentionJobHandler::new(
        pool.clone(),
        PostgresJobStore::new(pool.clone()),
    )?);
    let initial = handler.enqueue_initial(now).await?;
    assert!(initial.created);
    assert_eq!(initial.job.idempotency_key, Some(slot.identifier()));
    let replica =
        RetentionJobHandler::new(pool.clone(), PostgresJobStore::new(pool.clone()))?;
    let duplicate = replica.enqueue_initial(now).await?;
    assert!(!duplicate.created);
    assert_eq!(duplicate.job.id, initial.job.id);
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(pool.clone())),
        handler,
        WorkerConfig {
            worker_id: "platform-purge-test".into(),
            concurrency: 1,
            poll_interval: Duration::from_millis(10),
            ..WorkerConfig::default()
        },
    )?;
    let shutdown = ShutdownToken::new(Duration::from_secs(2));
    let task = tokio::spawn(runner.run(shutdown.clone()));
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status FROM job_outbox WHERE id = $1")
                .bind(initial.job.id)
                .fetch_one(&pool)
                .await?;
            if status == "succeeded" {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    shutdown.trigger();
    task.await??;
    finished??;
    let next = interval.next_slot(slot, jiff::Timestamp::now())?;
    let pending: Vec<(String, jiff_sqlx::Timestamp, Value)> = sqlx::query_as(
        "SELECT idempotency_key, run_after, payload FROM job_outbox WHERE job_type = $1 AND status = 'pending'",
    ).bind(PURGE_JOB_TYPE).fetch_all(&pool).await?;
    let [(key, run_after, payload)] = pending.as_slice() else {
        return Err(format!("expected one pending purge, found {}", pending.len()).into());
    };
    assert_eq!(*key, next.identifier());
    assert_eq!(run_after.to_jiff(), next.starts_at());
    assert_eq!(payload.get("slot"), Some(&json!(next.starts_at())));
    assert!(!replica.enqueue_initial(now).await?.created);
    let old: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM platform_inbound_receipts WHERE event_id = 'old')",
    )
    .fetch_one(&pool)
    .await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM platform_inbound_receipts WHERE event_id = 'recent')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!old);
    assert!(recent);
    Ok(())
}
{% endif %}
#[test]
fn unavailable_entitlements_answer_503_with_retry_after() {
    let retry_after = std::time::Duration::from_secs(7);
    let response = axum::response::IntoResponse::into_response(baukit_http::ApiError::from(
        baukit_suite::platform::EntitlementError::Unavailable { retry_after },
    ));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()),
        Some("7")
    );
}

#[tokio::test]
async fn standalone_is_free_and_partial_hub_settings_fail() -> Result<(), Box<dyn Error>> {
    let config = ProductConfig::default();
    let entitlements = config.platform.entitlements(
        Arc::new(baukit_suite::platform::InMemoryEntitlementCache::default()),
        None::<Arc<baukit_suite::platform::NoEntitlementBackend>>,
    )?;
    assert!(entitlements.has_tier(SUBJECT, "free", 0).await?);
    assert!(!entitlements.has_entitlement(SUBJECT, "export", 0).await?);
    let mut partial = ProductConfig::default();
    partial.platform.hub_issuer = Some("https://hub.example".into());
    assert!(partial.validate().is_err());
    Ok(())
}

#[tokio::test]
async fn ticket_source_keeps_authentication_and_unrelated_missing_resources_retryable()
-> Result<(), Box<dyn Error>> {
    for (status, code, expected) in [
        (
            404,
            "platform_subject_not_found",
            EntitlementSourceError::NoEntitlements,
        ),
        (
            403,
            "account_inactive",
            EntitlementSourceError::NoEntitlements,
        ),
        (404, "not_found", EntitlementSourceError::Unavailable),
        (403, "scope_missing", EntitlementSourceError::Unavailable),
        (503, "unavailable", EntitlementSourceError::Unavailable),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = Router::new().route(
            "/tickets",
            post(move || async move {
                baukit_http::ApiError::new(
                    StatusCode::from_u16(status).expect("status"),
                    code,
                    "fixture",
                )
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let hub = Hub { base, task };
        let config = settings(&hub.base);
        let source = HubTicketSource::new(&config.platform, &config.platform_hub)?;
        assert_eq!(source.pull(SUBJECT, PRODUCT).await, Err(expected));
    }
    Ok(())
}

#[tokio::test]
async fn ticket_source_rejects_a_signed_ticket_for_another_subject() -> Result<(), Box<dyn Error>> {
    let hub = hub().await?;
    let config = settings(&hub.base);
    let source = HubTicketSource::new(&config.platform, &config.platform_hub)?;
    assert_eq!(
        source.pull("suite|misbound", PRODUCT).await,
        Err(EntitlementSourceError::Invalid)
    );
    Ok(())
}

#[test]
fn hub_runtime_settings_require_a_valid_url_and_service_credential() {
    let config = settings("https://hub.example");
    assert!(config.platform_hub.validate_for(&config.platform).is_ok());
    for url in [
        "ftp://hub.example/tickets",
        "https://user:password@hub.example/tickets",
        "https://hub.example/tickets#fragment",
    ] {
        let mut hub = config.platform_hub.clone();
        hub.ticket_url = Some(url.into());
        assert!(hub.validate_for(&config.platform).is_err(), "{url}");
    }
    let mut hub = config.platform_hub.clone();
    hub.service_token = Some(Secret::new("bad\nheader".into()));
    assert!(hub.validate_for(&config.platform).is_err());
    hub.service_token = None;
    assert!(hub.validate_for(&config.platform).is_err());
}

#[tokio::test]
async fn platform_routes_sit_inside_the_rate_limiter() -> Result<(), Box<dyn Error>> {
    const QUOTA: u64 = 2;
    let pool = sqlx::PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused")?;
    let services = compose(pool, &settings("http://127.0.0.1:1"))?;
    let mut options = baukit_ratelimit::RateLimitOptions::default();
    options.ip.quota = baukit_ratelimit::Quota::new(QUOTA, std::time::Duration::from_secs(60), 0)?;
    let limits = RateLimits {
        store: baukit_ratelimit::SharedRateLimitStore::new(
            baukit_ratelimit::InMemoryRateLimitStore::default(),
        ),
        options,
    };
{% if context.auth_enabled %}    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier =
        baukit_auth::OidcVerifier::discover(baukit_auth::OidcConfig::new(issuer.issuer(), "api")?)
            .await?;
    let app = {{ context.app_crate }}_bin::protect_routes(
        Router::new(),
        [services.router],
        baukit_auth::AuthState::new(verifier),
        Some(&limits),
    )?;
{% else %}    let app = {{ context.app_crate }}_bin::rate_limited(services.router, Some(&limits));
{% endif %}    let mut statuses = Vec::new();
    for _ in 0..=QUOTA {
        let response = app.clone().oneshot(request("{}", "wrong")?).await?;
        statuses.push(response.status());
    }
    assert_eq!(
        statuses,
        [
            StatusCode::UNAUTHORIZED,
            StatusCode::UNAUTHORIZED,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );
    Ok(())
}
