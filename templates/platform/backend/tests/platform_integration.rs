use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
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
use baukit_config::{
    BaukitConfig, ConfigLoader, Environment, LiveSecret, PollOutcome, Secret, Validate,
    ValidationErrors,
};
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;
{% if context.auth_enabled %}use baukit_erasure::test_support::started_hash_keys;
{% else %}use baukit_suite::platform::{
    EntitlementEventHandler, EventContext, PlatformEventDecoder, PlatformEventHandler,
};
{% endif %}use baukit_suite::platform::{EntitlementSource, EntitlementSourceError, PostgresEntitlementCache};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use tower::ServiceExt;

use {{ context.app_crate }}_api::HubTicketSource;
use {{ context.app_crate }}_bin::ProductConfig;
use {{ context.app_crate }}_bin::RateLimits;
use {{ context.app_crate }}_bin::platform::PlatformServices;
use {{ context.app_crate }}_bin::platform::compose;
{% if not context.auth_enabled %}use {{ context.app_crate }}_bin::rate_limited;
use {{ context.app_crate }}_postgres::ErasedSubjectFilter;
use {{ context.app_crate }}_postgres::PostgresPlatformErasures;
use {{ context.app_crate }}_postgres::ProductPlatformHandler;
use {{ context.app_crate }}_postgres::lock_and_find_erased;
use {{ context.app_crate }}_services::LoggingPlatformEvents;
{% endif %}
{% if context.auth_enabled %}use crate::support::{
    database,
    erasure::{FixtureErasureApi, erasure_api},
    ports::test_credentials,
};
{% else %}use crate::support::database;
{% endif %}
const SUBJECT: &str = "suite|person-123";
const PRODUCT: &str = "{{ context.app_crate }}";
const SECRET: &str = "fixture-receiver-secret";

struct Hub {
    base: String,
{% if not context.auth_enabled %}    erasure_reports: ErasureReports,
{% endif %}    task: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

{% if not context.auth_enabled %}type ErasureReports = Arc<std::sync::Mutex<Vec<(String, Option<String>, Value)>>>;

{% endif %}async fn hub() -> Result<Hub, Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let key = SigningKey::from_bytes(&[19; 32]);
    let jwks = json!({"keys": [{"kid": "fixture", "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "x": URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes())}]});
    let issuer = base.clone();
{% if not context.auth_enabled %}    let erasure_reports = ErasureReports::default();
    let recorded = Arc::clone(&erasure_reports);
{% endif %}    let app = Router::new()
        .route("/keys", get(move || async move { Json(jwks) }))
        .route(
            "/tickets",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let issuer = issuer.clone();
                let key = key.clone();
                async move { issue_ticket(&headers, &body, &issuer, &key).map(Json) }
            }),
        ){% if not context.auth_enabled %}
        .route(
            "/platform/v1/erasures/{erasure_id}/receipts",
            post(
                move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| {
                    let recorded = Arc::clone(&recorded);
                    async move { record_erasure(&recorded, uri.path(), &headers, body) }
                },
            ),
        )
        .route(
            "/down/platform/v1/erasures/{erasure_id}/receipts",
            post(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/finalized/platform/v1/erasures/{erasure_id}/receipts",
            post(|| async {
                (
                    StatusCode::CONFLICT,
                    Json(json!({"error": {"code": "erasure_finalized"}})),
                )
            }),
        ){% endif %};
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
{% if context.auth_enabled %}    Ok(Hub { base, task })
{% else %}    Ok(Hub {
        base,
        erasure_reports,
        task,
    })
{% endif %}}

{% if not context.auth_enabled %}fn record_erasure(
    recorded: &ErasureReports,
    path: &str,
    headers: &HeaderMap,
    body: Value,
) -> Result<Json<Value>, StatusCode> {
    if headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        != Some("Bearer fixture-service-token")
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    match recorded.lock() {
        Ok(mut reports) => {
            reports.push((path.to_owned(), key, body));
            Ok(Json(
                json!({"productId": PRODUCT, "state": "completed", "errorCode": null, "reportedAt": 1_800_000_000}),
            ))
        }
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

{% endif %}fn issue_ticket(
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
    config.platform.receiver_secret = Some(LiveSecret::fixed(Secret::new(SECRET.into())));
    config.platform_hub.ticket_url = Some(format!("{base}/tickets"));
{% if not context.auth_enabled %}    config.platform_hub.api_url = Some(base.into());
{% endif %}    config.platform_hub.service_token = Some(LiveSecret::fixed(Secret::new(
        "fixture-service-token".into(),
    )));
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
    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let config = settings(&hub.base);
    config.validate()?;
{% if context.auth_enabled %}    started_hash_keys(&pool).await?;
    let erasures = erasure_api(pool.clone())?;
    let services = compose(pool.clone(), &config, erasures.service.store().clone())?;
{% else %}    let services = compose(pool.clone(), &config)?;
{% endif %}    let mut event: Value = serde_json::from_str(include_str!("fixtures/platform-event.json"))?;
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
{% if context.auth_enabled %}    event["eventId"] = json!("platform-fixture-erasure");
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
{% endif %}    let cache = PostgresEntitlementCache::without_accounts(pool.clone());
    let now = jiff::Timestamp::now().as_second();
    assert_verified_entitlements(&cache, &services, now).await?;
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_inbound_receipts")
        .fetch_one(&pool)
        .await?;
    assert_eq!(receipts, 1);
    sqlx::query("INSERT INTO platform_inbound_receipts(event_id,body_hash,received_at) VALUES('old',decode(repeat('00',32),'hex'),now()-interval '31 days'),('recent',decode(repeat('00',32),'hex'),now()-interval '29 days')").execute(&pool).await?;
{% if context.worker %}    run_receipt_purge(pool.clone()).await?;
{% else %}    let report = {{ context.app_crate }}_bin::maintenance(&pool)
        .run(&baukit_core::clock::SystemClock, || false)
        .await;
    assert!(report.is_complete(), "{report:?}");
{% endif %}    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_inbound_receipts")
        .fetch_one(&pool)
        .await?;
    assert_eq!(receipts, 2);
{% if context.auth_enabled %}    check_account_erasure(&erasures, &cache, &services, &body, &pool).await?;
{% endif %}    pool.close().await;
    Ok(())
}

{% if context.auth_enabled %}async fn check_account_erasure(
    erasures: &FixtureErasureApi,
    cache: &PostgresEntitlementCache,
    services: &PlatformServices,
    body: &str,
    pool: &sqlx::PgPool,
) -> Result<(), Box<dyn Error>> {
    use baukit_erasure::ProductErasure;
    use baukit_suite::platform::EntitlementCache;

    use {{ context.app_crate }}_bin::platform::product_erasure;

    let mut tx = baukit_erasure::PgUnitOfWork::new(pool.begin().await?);
    {{ context.app_crate }}_bin::profile_erasure(pool.clone())?
        .erase(&mut tx, SUBJECT)
        .await?;
    tx.into_transaction().rollback().await?;
    assert_eq!(cache.revision(SUBJECT, PRODUCT).await?, 7);

    let mut hub = ProductConfig::default();
    hub.platform_hub.identity_domain = Some("suite".into());
    let product = product_erasure(pool.clone(), &hub)?;
    let login = SUBJECT.strip_prefix("suite|").ok_or("no suite subject")?;
    erasures
        .service
        .erase(login, None, "platform-erasure-01", &product)
        .await?;
    assert_eq!(cache.revision(SUBJECT, PRODUCT).await?, 0);
    let now = jiff::Timestamp::now().as_second();
    assert!(cache.get(SUBJECT, PRODUCT, now).await?.is_none());

    let mut late: Value = serde_json::from_str(body)?;
    late.as_object_mut()
        .ok_or("the event is no object")?
        .insert("eventId".into(), json!("platform-fixture-late"));
    let response = services
        .router
        .clone()
        .oneshot(request(&serde_json::to_string(&late)?, SECRET)?)
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(cache.revision(SUBJECT, PRODUCT).await?, 0);
    Ok(())
}

{% endif %}{% if not context.auth_enabled %}const OTHER_SUBJECT: &str = "suite|person-456";
const ERASURE_ID: &str = "018f1234-5678-7abc-8def-012345678901";
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;

fn platform_event(
    event_id: &str,
    kind: &str,
    subject: &str,
    payload: &Value,
) -> Result<String, Box<dyn Error>> {
    let occurred_at = jiff::Timestamp::now().round(jiff::Unit::Second)?;
    Ok(serde_json::to_string(&json!({
        "eventId": event_id,
        "type": format!("identity_hub.{kind}"),
        "userId": subject,
        "occurredAt": occurred_at.to_string(),
        "sourceApp": "identity_hub",
        "schemaVersion": 1,
        "payload": payload,
    }))?)
}

fn entitlements_changed(
    event_id: &str,
    subject: &str,
    revision: u64,
) -> Result<String, Box<dyn Error>> {
    platform_event(
        event_id,
        "entitlements.changed",
        subject,
        &json!({"suiteSubject": subject, "product": PRODUCT, "revision": revision}),
    )
}

fn erasure_requested(event_id: &str) -> Result<String, Box<dyn Error>> {
    platform_event(
        event_id,
        "account.erasure_requested",
        SUBJECT,
        &json!({"suiteSubject": SUBJECT, "erasureId": ERASURE_ID}),
    )
}

async fn deliver(services: &PlatformServices, body: &str) -> Result<StatusCode, Box<dyn Error>> {
    Ok(services
        .router
        .clone()
        .oneshot(request(body, SECRET)?)
        .await?
        .status())
}

async fn cached_rows(pool: &sqlx::PgPool, subject: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM platform_entitlement_cache WHERE subject = $1")
        .bind(subject)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn signed_erasure_event_forgets_only_that_subject_and_reports_completion()
-> Result<(), Box<dyn Error>> {
    use {{ context.app_crate }}_api::HubErasureCompletions;
    use {{ context.app_crate }}_bin::platform::purge_erasure_fences;
    use {{ context.app_crate }}_bin::platform::report_erasures;

    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let config = settings(&hub.base);
    config.validate()?;
    let services = compose(pool.clone(), &config)?;
    for (event_id, subject) in [("grant-subject", SUBJECT), ("grant-other", OTHER_SUBJECT)] {
        let body = entitlements_changed(event_id, subject, 7)?;
        assert_eq!(deliver(&services, &body).await?, StatusCode::NO_CONTENT);
    }
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 1);

    let erasure = erasure_requested("erase-subject")?;
    let decoder = PlatformEventDecoder::new("identity_hub".into(), None)?;
    let event = decoder.decode(erasure.as_bytes(), jiff::Timestamp::now())?;
    let handler = ProductPlatformHandler(LoggingPlatformEvents);
    let mut tx = pool.begin().await?;
    handler
        .handle(&event, &mut EventContext::with_postgres(&mut tx))
        .await?;
    tx.rollback().await?;
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 1);
    let erasures = PostgresPlatformErasures::new(pool.clone());
    assert!(!erasures.is_erased(SUBJECT).await?);

    assert_eq!(deliver(&services, &erasure).await?, StatusCode::NO_CONTENT);
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 0);
    assert_eq!(cached_rows(&pool, OTHER_SUBJECT).await?, 1);
    assert!(erasures.is_erased(SUBJECT).await?);
    assert!(!erasures.is_erased(OTHER_SUBJECT).await?);

    let late = entitlements_changed("late-grant", SUBJECT, 7)?;
    assert_eq!(deliver(&services, &late).await?, StatusCode::NO_CONTENT);
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 0);
    sqlx::query("DELETE FROM platform_entitlement_cache WHERE subject = $1")
        .bind(OTHER_SUBJECT)
        .execute(&pool)
        .await?;
    let fresh = entitlements_changed("fresh-grant", OTHER_SUBJECT, 7)?;
    assert_eq!(deliver(&services, &fresh).await?, StatusCode::NO_CONTENT);
    assert_eq!(cached_rows(&pool, OTHER_SUBJECT).await?, 1);

    let mut down = config.platform_hub.clone();
    down.api_url = Some(format!("{}/down", hub.base));
    let failing = HubErasureCompletions::new(&config.platform, &down)?;
    assert!(report_erasures(&erasures, &failing).await.is_err());
    assert_eq!(erasures.unreported(10).await?.len(), 1);

    let completions = HubErasureCompletions::new(&config.platform, &config.platform_hub)?;
    assert_eq!(report_erasures(&erasures, &completions).await?, 1);
    assert_eq!(report_erasures(&erasures, &completions).await?, 0);
    let reports = hub
        .erasure_reports
        .lock()
        .map_err(|_| "erasure reports lock poisoned")?
        .clone();
    assert_eq!(
        reports,
        [(
            format!("/platform/v1/erasures/{ERASURE_ID}/receipts"),
            None,
            json!({"state": "completed"})
        )]
    );

    sqlx::query("UPDATE platform_erasures SET reported_at = NULL")
        .execute(&pool)
        .await?;
    let mut closed = config.platform_hub.clone();
    closed.api_url = Some(format!("{}/finalized", hub.base));
    let finalized = HubErasureCompletions::new(&config.platform, &closed)?;
    assert_eq!(report_erasures(&erasures, &finalized).await?, 1);
    assert!(erasures.unreported(10).await?.is_empty());

    assert_eq!(purge_erasure_fences(&erasures).await?, 0);
    sqlx::query("UPDATE platform_erasures SET reported_at = now() - interval '31 days'")
        .execute(&pool)
        .await?;
    assert_eq!(purge_erasure_fences(&erasures).await?, 1);
    assert!(!erasures.is_erased(SUBJECT).await?);
    pool.close().await;
    Ok(())
}

const REJECT_REPORTS: &str = "
    CREATE FUNCTION reject_report() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
        RAISE EXCEPTION 'rejected %', NEW.erasure_id USING ERRCODE = 'invalid_text_representation';
    END $$;
    CREATE TRIGGER reject_report BEFORE UPDATE ON platform_erasures
        FOR EACH ROW EXECUTE FUNCTION reject_report()";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_erasure_write_logs_its_cause_once_and_no_value_of_the_row()
-> Result<(), Box<dyn Error>> {
    let (fixture, pool) = database::start().await?;
    begin_erasure(&pool).await?.commit().await?;
    let owner = database::owner_pool(&fixture).await?;
    sqlx::raw_sql(REJECT_REPORTS).execute(&owner).await?;
    let erasures = PostgresPlatformErasures::new(pool.clone());
    let capture = baukit_test::TraceCapture::install();

    let reported = erasures.mark_reported(ERASURE_ID.parse()?).await;

    assert!(reported.is_err());
    baukit_test::assert_failure_logged_once(&capture, ERASURE_ID);
    owner.close().await;
    pool.close().await;
    Ok(())
}

/// Waits until `task` ends or waits for a lock, so that the caller can commit what it holds.
async fn blocked_or_done<T>(
    pool: &sqlx::PgPool,
    task: &tokio::task::JoinHandle<T>,
) -> Result<(), Box<dyn Error>> {
    for _ in 0..LOCK_POLLS {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await?;
        if blocked || task.is_finished() {
            return Ok(());
        }
        tokio::time::sleep(LOCK_POLL).await;
    }
    Err("the task neither ended nor waited for a lock".into())
}

fn deliver_beside(
    services: &PlatformServices,
    body: &str,
) -> Result<tokio::task::JoinHandle<StatusCode>, Box<dyn Error>> {
    let delivery = services.router.clone().oneshot(request(body, SECRET)?);
    Ok(tokio::spawn(async move {
        match delivery.await {
            Ok(response) => response.status(),
            Err(never) => match never {},
        }
    }))
}

async fn begin_erasure(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, Box<dyn Error>> {
    let event = PlatformEventDecoder::new("identity_hub".into(), None)?.decode(
        erasure_requested("running-erasure")?.as_bytes(),
        jiff::Timestamp::now(),
    )?;
    let mut erasure = pool.begin().await?;
    ProductPlatformHandler(LoggingPlatformEvents)
        .handle(&event, &mut EventContext::with_postgres(&mut erasure))
        .await?;
    Ok(erasure)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_entitlement_event_beside_a_running_erasure_leaves_no_row() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let services = compose(pool.clone(), &settings(&hub.base))?;
    let erasure = begin_erasure(&pool).await?;
    let grant = deliver_beside(&services, &entitlements_changed("grant", SUBJECT, 7)?)?;
    blocked_or_done(&pool, &grant).await?;
    erasure.commit().await?;
    assert_eq!(grant.await?, StatusCode::NO_CONTENT);
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 0);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_beside_a_running_entitlement_event_leaves_no_row() -> Result<(), Box<dyn Error>>
{
    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let config = settings(&hub.base);
    let services = compose(pool.clone(), &config)?;
    let handler = ErasedSubjectFilter::new(
        pool.clone(),
        EntitlementEventHandler::new(
            PRODUCT.into(),
            Arc::new(PostgresEntitlementCache::without_accounts(pool.clone())),
            Arc::new(HubTicketSource::new(
                &config.platform,
                &config.platform_hub,
            )?),
            Arc::new(ProductPlatformHandler(LoggingPlatformEvents)),
        ),
    );
    let grant = PlatformEventDecoder::new("identity_hub".into(), None)?.decode(
        entitlements_changed("grant", SUBJECT, 7)?.as_bytes(),
        jiff::Timestamp::now(),
    )?;
    let prepared = handler
        .prepare(&grant)
        .await?
        .ok_or("the event was not prepared")?;
    let mut receipt = pool.begin().await?;
    prepared
        .handle(&grant, &mut EventContext::with_postgres(&mut receipt))
        .await?;
    let erasure = deliver_beside(&services, &erasure_requested("erasure")?)?;
    blocked_or_done(&pool, &erasure).await?;
    receipt.commit().await?;
    assert_eq!(erasure.await?, StatusCode::NO_CONTENT);
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 0);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_read_beside_a_running_erasure_leaves_no_row() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let services = compose(pool.clone(), &settings(&hub.base))?;
    let erasure = begin_erasure(&pool).await?;
    let now = jiff::Timestamp::now().as_second();
    services.entitlements.current(SUBJECT, now).await?;
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 1);
    let erasures = PostgresPlatformErasures::new(pool.clone());
    let check = tokio::spawn({
        let erasures = erasures.clone();
        async move { erasures.forget_if_erased(SUBJECT).await }
    });
    blocked_or_done(&pool, &check).await?;
    erasure.commit().await?;
    assert!(check.await??);
    assert_eq!(cached_rows(&pool, SUBJECT).await?, 0);

    services.entitlements.current(OTHER_SUBJECT, now).await?;
    assert!(!erasures.forget_if_erased(OTHER_SUBJECT).await?);
    assert_eq!(cached_rows(&pool, OTHER_SUBJECT).await?, 1);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_waits_for_a_handler_that_locked_its_people() -> Result<(), Box<dyn Error>> {
    let (_fixture, pool) = database::start().await?;
    let hub = hub().await?;
    let services = compose(pool.clone(), &settings(&hub.base))?;
    let people = [OTHER_SUBJECT, SUBJECT];
    let mut write = pool.begin().await?;
    assert!(lock_and_find_erased(&mut write, &people).await?.is_empty());
    let erasure = deliver_beside(&services, &erasure_requested("erasure")?)?;
    blocked_or_done(&pool, &erasure).await?;
    assert!(!erasure.is_finished());
    write.commit().await?;
    assert_eq!(erasure.await?, StatusCode::NO_CONTENT);

    let mut late = pool.begin().await?;
    assert_eq!(lock_and_find_erased(&mut late, &people).await?, [SUBJECT]);
    late.commit().await?;
    pool.close().await;
    Ok(())
}

{% endif %}async fn assert_verified_entitlements(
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
    use std::time::Duration;

    use {{ context.app_crate }}_worker::WorkerJobHandler;

    let now = jiff::Timestamp::now();
    let interval = FixedUtcInterval::new(Duration::from_secs(24 * 60 * 60))?;
    let slot = interval.slot_at(now)?;
    let handler = Arc::new(WorkerJobHandler::new(
        {{ context.app_crate }}_bin::maintenance(&pool),
        PostgresJobStore::new(pool.clone()),
    )?);
    let initial = handler.maintenance().enqueue_initial(now).await?;
    assert!(initial.created);
    assert_eq!(initial.job.idempotency_key, Some(slot.identifier()));
    let replica = WorkerJobHandler::new(
        {{ context.app_crate }}_bin::maintenance(&pool),
        PostgresJobStore::new(pool.clone()),
    )?;
    let duplicate = replica.maintenance().enqueue_initial(now).await?;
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
    ).bind(baukit_ops::maintenance::MAINTENANCE_JOB_TYPE).fetch_all(&pool).await?;
    let [(key, run_after, payload)] = pending.as_slice() else {
        return Err(format!("expected one pending purge, found {}", pending.len()).into());
    };
    assert_eq!(*key, next.identifier());
    assert_eq!(run_after.to_jiff(), next.starts_at());
    assert_eq!(payload.get("slot"), Some(&json!(next.starts_at())));
    let repeated = replica.maintenance().enqueue_initial(now).await?;
    assert!(!repeated.created);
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
{% if context.auth_enabled %}        let hub = Hub { base, task };
{% else %}        let hub = Hub {
            base,
            erasure_reports: ErasureReports::default(),
            task,
        };
{% endif %}        let config = settings(&hub.base);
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

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct TokenSettings {
    #[serde(skip_serializing)]
    service_token: Option<LiveSecret>,
}

impl Validate for TokenSettings {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[tokio::test]
async fn ticket_source_sends_a_rotated_service_token() -> Result<(), Box<dyn Error>> {
    let hub = hub().await?;
    let secrets = tempfile::tempdir()?;
    let token_file = secrets.path().join("HUB__SERVICE_TOKEN");
    std::fs::write(&token_file, "replaced-service-token")?;
    let (tokens, reloader): (BaukitConfig<TokenSettings>, _) =
        ConfigLoader::new("hub", Environment::Production)?
            .secrets_dir(secrets.path())
            .load_reloadable()?;
    let mut config = settings(&hub.base);
    config.platform_hub.service_token = tokens.product.service_token;
    let source = HubTicketSource::new(&config.platform, &config.platform_hub)?;
    assert!(source.pull(SUBJECT, PRODUCT).await.is_err());

    std::fs::write(&token_file, "fixture-service-token")?;
    assert!(matches!(reloader.poll(), PollOutcome::Changed(_)));
    assert_eq!(source.pull(SUBJECT, PRODUCT).await?.tier, "paid");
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
    hub.service_token = Some(LiveSecret::fixed(Secret::new("bad\nheader".into())));
    assert!(hub.validate_for(&config.platform).is_err());
    hub.service_token = None;
    assert!(hub.validate_for(&config.platform).is_err());
{% if not context.auth_enabled %}    let mut hub = config.platform_hub.clone();
    hub.api_url = None;
    assert!(hub.validate_for(&config.platform).is_err());
    hub.api_url = Some("https://user:password@hub.example".into());
    assert!(hub.validate_for(&config.platform).is_err());
    let mut standalone = ProductConfig::default();
    standalone.platform_hub.api_url = Some("https://hub.example".into());
    assert!(
        standalone
            .platform_hub
            .validate_for(&standalone.platform)
            .is_err()
    );
{% endif %}}

#[tokio::test]
async fn platform_routes_sit_inside_the_rate_limiter() -> Result<(), Box<dyn Error>> {
    const QUOTA: u64 = 2;
    let pool = sqlx::PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused")?;
{% if context.auth_enabled %}    let erasures = erasure_api(pool.clone())?.service.store().clone();
    let services = compose(pool, &settings("http://127.0.0.1:1"), erasures)?;
{% else %}    let services = compose(pool, &settings("http://127.0.0.1:1"))?;
{% endif %}    let mut options = baukit_ratelimit::RateLimitOptions::default();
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
        baukit_auth::client_grant::GrantCheck::new(
            test_credentials()?.grants,
            Arc::new({{ context.app_crate }}_bin::InMemoryUserRepository::new()),
            baukit_auth::client_grant::ManageUrl::new("https://app.example/settings/permissions")?,
        ),
        &{{ context.app_crate }}_api::access::access_table()?,
        Some(&limits),
    )?;
{% else %}    let app = rate_limited(services.router, Some(&limits));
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
