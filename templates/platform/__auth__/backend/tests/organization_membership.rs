use std::{
    collections::HashMap,
    error::Error,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{Path, State},
    http::{Request, StatusCode},
    routing::get,
};
use baukit_auth::Principal;
use baukit_config::{Environment, HttpConfig, LiveSecret, Secret, Validate};
use baukit_core::webhook_signature::sign_webhook_hmac_sha256;
use baukit_runtime::{DeploymentEnvironment, ProcessKind, ServiceInfo, build_info};
use baukit_suite::platform::{
    AccountEntitlement, AccountPlan, CreditBalance, OrganizationRole, PlanError, PlanMode,
};
use baukit_telemetry::TelemetryBuilder;
use baukit_test::{OperationFixtures, RouteObservabilityCase, TraceCapture};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use {{ context.app_crate }}_api::OrganizationApi;
use {{ context.app_crate }}_api::finalize_api;
use {{ context.app_crate }}_api::organization_membership_router;
use {{ context.app_crate }}_bin::{
    ProductConfig,
    platform::{PlatformServices, compose},
};

const ORGANIZATION: Uuid = Uuid::from_u128(7);
const OTHER_ORGANIZATION: Uuid = Uuid::from_u128(8);
const SECRET: &str = "fixture-receiver-secret";

/// Lists `suite|alice` as a member and `suite|bill` as a billing contact of `ORGANIZATION`.
struct FixedPlan;

impl AccountPlan for FixedPlan {
    fn mode(&self) -> PlanMode {
        PlanMode::Hub
    }

    async fn refresh(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::OrganizationNotAccessible)
    }

    async fn current(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::OrganizationNotAccessible)
    }

    async fn credits(&self, _: &str) -> Result<CreditBalance, PlanError> {
        Err(PlanError::OrganizationNotAccessible)
    }

    async fn membership(
        &self,
        organization_id: Uuid,
        suite_subject: &str,
    ) -> Result<Option<OrganizationRole>, PlanError> {
        Ok(match (organization_id, suite_subject) {
            (ORGANIZATION, "suite|alice") => Some(OrganizationRole::Member),
            (ORGANIZATION, "suite|bill") => Some(OrganizationRole::Billing),
            _ => None,
        })
    }
}

async fn read(
    routes: &Router,
    organization: Uuid,
    subject: Option<&str>,
) -> Result<StatusCode, Box<dyn Error>> {
    let mut request =
        Request::get(format!("/organizations/{organization}/membership")).body(Body::empty())?;
    if let Some(subject) = subject {
        request.extensions_mut().insert(Principal::new(subject));
    }
    Ok(routes.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn only_members_of_the_organization_read_their_role() -> Result<(), Box<dyn Error>> {
    let api = OrganizationApi::new(Some(Arc::new(FixedPlan)), Some("suite".into()));
    let routes = organization_membership_router(api);
    for (organization, subject, expected) in [
        (ORGANIZATION, Some("alice"), StatusCode::OK),
        (ORGANIZATION, Some("bob"), StatusCode::FORBIDDEN),
        (ORGANIZATION, Some("bill"), StatusCode::FORBIDDEN),
        (OTHER_ORGANIZATION, Some("alice"), StatusCode::FORBIDDEN),
        (ORGANIZATION, None, StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(
            read(&routes, organization, subject).await?,
            expected,
            "{organization} {subject:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn without_a_hub_no_organization_is_accessible() -> Result<(), Box<dyn Error>> {
    let routes = organization_membership_router(OrganizationApi::<FixedPlan>::new(None, None));
    assert_eq!(
        read(&routes, ORGANIZATION, Some("alice")).await?,
        StatusCode::FORBIDDEN
    );
    Ok(())
}

/// A plan whose hub is down.
struct FailingPlan;

impl AccountPlan for FailingPlan {
    fn mode(&self) -> PlanMode {
        PlanMode::Hub
    }

    async fn refresh(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::EntitlementsUnavailable)
    }

    async fn current(&self, _: &str) -> Result<AccountEntitlement, PlanError> {
        Err(PlanError::EntitlementsUnavailable)
    }

    async fn credits(&self, _: &str) -> Result<CreditBalance, PlanError> {
        Err(PlanError::CreditsUnavailable)
    }

    async fn membership(&self, _: Uuid, _: &str) -> Result<Option<OrganizationRole>, PlanError> {
        Err(PlanError::EntitlementsUnavailable)
    }
}

fn served<P: AccountPlan>(plan: P) -> Result<Router, Box<dyn Error>> {
    let api = OrganizationApi::new(Some(Arc::new(plan)), Some("suite".into()));
    let routes = organization_membership_router(api).layer(Extension(Principal::new("alice")));
    Ok(finalize_api(
        routes,
        &HttpConfig::default(),
        Environment::Local,
    )?)
}

#[tokio::test]
async fn the_route_traces_and_logs_and_a_hub_outage_is_retryable() -> Result<(), Box<dyn Error>> {
    let service = ServiceInfo::new(
        "organization-membership",
        ProcessKind::Api,
        build_info!(),
        DeploymentEnvironment::Local,
    );
    let _global = TelemetryBuilder::new(service.telemetry_identity().clone())
        .filter("off")
        .init()?;
    let capture = TraceCapture::install();
    let mut document = serde_json::to_value({{ context.app_crate }}_api::openapi_document())?;
    document
        .get_mut("paths")
        .and_then(Value::as_object_mut)
        .ok_or("the OpenAPI document has no paths")?
        .retain(|path, _| path.starts_with("/organizations/"));
    let report = baukit_test::assert_route_observability(
        &document,
        &capture,
        &OperationFixtures::new().path_value("organizationId", ORGANIZATION.to_string()),
        &RouteObservabilityCase::new(served(FixedPlan)?, served(FailingPlan)?)
            .without_forced_failure(
                "get",
                "/organizations/{organizationId}/membership",
                "a hub outage answers a retryable 503, which writes no ERROR line",
            ),
    )
    .await;
    assert_eq!(
        report.probed,
        ["GET /organizations/{organizationId}/membership"]
    );
    assert_eq!(
        read(&served(FailingPlan)?, ORGANIZATION, None).await?,
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}

/// The hub's membership list, served over HTTP, with the number of reads it answered.
#[derive(Clone, Default)]
struct Hub {
    roles: Arc<Mutex<HashMap<String, &'static str>>>,
    reads: Arc<AtomicUsize>,
}

impl Hub {
    fn set(&self, subject: &str, role: Option<&'static str>) -> Result<(), Box<dyn Error>> {
        let mut roles = self.roles.lock().map_err(|_| "hub roles lock poisoned")?;
        match role {
            Some(role) => roles.insert(subject.to_owned(), role),
            None => roles.remove(subject),
        };
        Ok(())
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    async fn serve(&self) -> Result<String, Box<dyn Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route(
                "/platform/v1/accounts/{subject}/organizations",
                get(organizations),
            )
            .with_state(self.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(base)
    }
}

async fn organizations(
    State(hub): State<Hub>,
    Path(subject): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    hub.reads.fetch_add(1, Ordering::SeqCst);
    let roles = hub
        .roles
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let items: Vec<Value> = roles
        .get(&subject)
        .map(|role| json!({"organizationId": ORGANIZATION, "accountRole": role}))
        .into_iter()
        .collect();
    Ok(Json(json!({"items": items, "nextCursor": null})))
}

fn settings(base: &str) -> ProductConfig {
    let mut config = ProductConfig::default();
    config.platform.hub_issuer = Some(base.into());
    config.platform.jwks_url = Some(format!("{base}/keys"));
    config.platform.product_id = "{{ context.app_crate }}".into();
    config.platform.source_app = "identity_hub".into();
    config.platform.receiver_secret = Some(LiveSecret::fixed(Secret::new(SECRET.into())));
    config.platform_hub.ticket_url = Some(format!("{base}/tickets"));
    config.platform_hub.api_url = Some(base.into());
    config.platform_hub.identity_domain = Some("suite".into());
    config.platform_hub.service_token = Some(LiveSecret::fixed(Secret::new(
        "fixture-service-token".into(),
    )));
    config.platform_hub.allow_local_http = true;
    config
}

async fn deliver_change(
    services: &PlatformServices,
    subject: &str,
    status: &str,
    role: &str,
) -> Result<StatusCode, Box<dyn Error>> {
    let now = jiff::Timestamp::now();
    let event_id = format!("{subject}-{status}-{role}");
    let body = json!({
        "eventId": event_id,
        "type": "identity_hub.organization.membership_changed",
        "userId": subject,
        "occurredAt": now.round(jiff::Unit::Second)?.to_string(),
        "sourceApp": "identity_hub",
        "schemaVersion": 1,
        "payload": {
            "organizationId": ORGANIZATION,
            "suiteSubject": subject,
            "status": status,
            "accountRole": role,
        },
    })
    .to_string();
    let seconds = now.as_second();
    let signature =
        sign_webhook_hmac_sha256(SECRET.as_bytes(), seconds, "attempt", body.as_bytes());
    let request = Request::post("/platform/inbound")
        .header("content-type", "application/json")
        .header("x-suite-source", "identity_hub")
        .header("x-suite-timestamp", seconds.to_string())
        .header("x-suite-delivery-id", "attempt")
        .header("x-suite-signature", signature)
        .body(Body::from(body))?;
    Ok(services.router.clone().oneshot(request).await?.status())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_hub_event_evicts_only_the_cached_membership_it_names() -> Result<(), Box<dyn Error>> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let fixture = baukit_test::start_postgres_with_owner_migrations(
        &migrations,
        baukit_test::PostgresMigrationOwner::default(){% if context.postgres_owner_create_role %}.with_create_role(){% endif %},
    )
    .await?;
    let owner_url = fixture.owner_connection_url().ok_or("missing owner URL")?;
    let pool = sqlx::PgPool::connect(owner_url).await?;
    let hub = Hub::default();
    hub.set("suite|alice", Some("member"))?;
    hub.set("suite|bob", Some("admin"))?;
    let config = settings(&hub.serve().await?);
    config.validate()?;
    let services = compose(pool.clone(), &config)?;
    let routes = services.organization_routes.clone();

    for subject in ["alice", "alice", "bob", "bob"] {
        assert_eq!(
            read(&routes, ORGANIZATION, Some(subject)).await?,
            StatusCode::OK
        );
    }
    assert_eq!(hub.reads(), 2, "the second read of each member is cached");

    hub.set("suite|alice", None)?;
    assert_eq!(
        read(&routes, ORGANIZATION, Some("alice")).await?,
        StatusCode::OK,
        "the cache answers until the event arrives"
    );
    let status = deliver_change(&services, "suite|alice", "removed", "member").await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        read(&routes, ORGANIZATION, Some("alice")).await?,
        StatusCode::FORBIDDEN
    );
    assert_eq!(hub.reads(), 3);

    assert_eq!(
        read(&routes, ORGANIZATION, Some("bob")).await?,
        StatusCode::OK
    );
    assert_eq!(hub.reads(), 3, "bob's entry survives alice's eviction");
    pool.close().await;
    Ok(())
}

#[test]
fn an_api_url_needs_an_identity_domain() {
    let config = settings("https://hub.example");
    assert!(config.platform_hub.validate_for(&config.platform).is_ok());
    for domain in [None, Some(""), Some(" suite"), Some("a|b")] {
        let mut hub = config.platform_hub.clone();
        hub.identity_domain = domain.map(str::to_owned);
        assert!(hub.validate_for(&config.platform).is_err(), "{domain:?}");
    }
    let mut hub = config.platform_hub.clone();
    hub.api_url = None;
    hub.identity_domain = None;
    assert!(hub.validate_for(&config.platform).is_ok());
}
