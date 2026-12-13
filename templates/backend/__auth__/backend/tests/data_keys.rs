use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use baukit_audit::{AuditAction, AuditError, AuditEvents, NoAuditEvents};
use baukit_config::{Environment, LiveSecret, Secret};
use baukit_credential_vault::managed::{
    ManagedKeyError, PostgresKeyRingStore, RingName, RotationRequest,
};
use baukit_erasure::ERASURE_HASH_RING;
use baukit_ops::keys_admin::{ADMIN_PRINCIPAL, KeyRotationRequests, ROTATE_KEYS_PATH};
use baukit_ratelimit::QuotaError;
use sqlx::PgPool;
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::{
    BROWSER_SESSION_RING, DataKeySettings, DataKeys, ROTATE_KEYS_REQUESTS_PER_PERIOD, audit_events,
    mount_rotate_keys_route,
};

const TOKEN: &str = "expected-admin-token";
const CLIENT_PORT: u16 = 40_000;
const BODY_LIMIT: usize = 4096;

/// What the fakes of one test saw, in the order of the calls.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    fn push(&self, call: String) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[derive(Default)]
struct AnyRing(Calls);

impl KeyRotationRequests for AnyRing {
    async fn request_rotation(
        &self,
        ring: &RingName,
    ) -> Result<Option<RotationRequest>, ManagedKeyError> {
        self.0.push(format!("rotation of {ring}"));
        Ok(Some(RotationRequest::Accepted))
    }
}

#[derive(Clone)]
struct AuditSink(Calls);

impl AuditEvents for AuditSink {
    async fn record(
        &self,
        action: AuditAction<'_>,
        _at: jiff::Timestamp,
    ) -> Result<(), AuditError> {
        if let AuditAction::ConfigChanged { actor, key } = action {
            let actor = actor.unwrap_or("system");
            self.0.push(format!("{} by {actor}", key.as_str()));
        }
        Ok(())
    }
}

fn admin_token() -> LiveSecret {
    LiveSecret::fixed(Secret::new(TOKEN.to_owned()))
}

fn unaudited_operations(admin_token: Option<&LiveSecret>) -> Result<Router, QuotaError> {
    let rings = AnyRing::default();
    mount_rotate_keys_route(Router::new(), rings, admin_token, NoAuditEvents)
}

async fn rotate(router: &Router, token: &str) -> Result<(StatusCode, String), Box<dyn Error>> {
    rotate_ring(router, token, BROWSER_SESSION_RING).await
}

async fn rotate_ring(
    router: &Router,
    token: &str,
    ring: &str,
) -> Result<(StatusCode, String), Box<dyn Error>> {
    let mut request = Request::post(ROTATE_KEYS_PATH)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::json!({"ring": ring}).to_string()))?;
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            CLIENT_PORT,
        ))));
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), BODY_LIMIT).await?;
    Ok((status, String::from_utf8(body.to_vec())?))
}

#[tokio::test]
async fn the_rotation_route_is_absent_without_an_admin_token() -> Result<(), Box<dyn Error>> {
    let operations = unaudited_operations(None)?;
    assert_eq!(rotate(&operations, TOKEN).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn the_rotation_route_rejects_a_wrong_token() -> Result<(), Box<dyn Error>> {
    let operations = unaudited_operations(Some(&admin_token()))?;
    assert_eq!(
        rotate(&operations, "wrong-admin-token").await?.0,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn the_rotation_route_answers_429_once_the_ip_quota_is_used_up() -> Result<(), Box<dyn Error>>
{
    let operations = unaudited_operations(Some(&admin_token()))?;
    for _ in 0..ROTATE_KEYS_REQUESTS_PER_PERIOD {
        assert_eq!(rotate(&operations, TOKEN).await?.0, StatusCode::ACCEPTED);
    }
    assert_eq!(
        rotate(&operations, TOKEN).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    Ok(())
}

#[tokio::test]
async fn an_operators_request_is_recorded_before_it_reaches_the_ring() -> Result<(), Box<dyn Error>>
{
    let calls = Calls::default();
    let operations = mount_rotate_keys_route(
        Router::new(),
        AnyRing(calls.clone()),
        Some(&admin_token()),
        AuditSink(calls.clone()),
    )?;
    assert_eq!(rotate(&operations, TOKEN).await?.0, StatusCode::ACCEPTED);
    assert_eq!(
        calls.take(),
        [
            format!("rotate_keys:{BROWSER_SESSION_RING} by {ADMIN_PRINCIPAL}"),
            format!("rotation of {BROWSER_SESSION_RING}"),
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_first_start_creates_audited_keys_and_a_rotation_can_be_requested_once()
-> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let container = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = container
        .owner_connection_url()
        .ok_or("missing owner URL")?;
    let pool = PgPool::connect(owner_url).await?;
    let settings = DataKeySettings::default();
    for _ in 0..2 {
        DataKeys::start(pool.clone(), &settings, Environment::Local).await?;
    }
    let entries: Vec<(String, String)> = sqlx::query_as(
        "SELECT payload->>'action', payload->>'target' FROM baukit_audit_entries
         WHERE event_type = 'admin_action' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        entries,
        [BROWSER_SESSION_RING, ERASURE_HASH_RING]
            .map(|ring| ("data_key_created".to_owned(), format!("{ring}:1")))
    );

    let rings = PostgresKeyRingStore::new(pool.clone());
    let audit = audit_events(pool)?;
    let operations = mount_rotate_keys_route(Router::new(), rings, Some(&admin_token()), audit)?;
    for ring in [BROWSER_SESSION_RING, ERASURE_HASH_RING] {
        let (status, body) = rotate_ring(&operations, TOKEN, ring).await?;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::ACCEPTED, r#"{"rotation":"accepted"}"#)
        );
    }
    let (status, body) = rotate(&operations, TOKEN).await?;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"rotation":"already_running"}"#)
    );
    Ok(())
}
