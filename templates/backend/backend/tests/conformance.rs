{% if context.auth_enabled or context.worker %}use std::{error::Error, sync::Arc, time::Duration};
{% else %}use std::{error::Error, time::Duration};
{% endif %}
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header, request::Builder},
    response::IntoResponse as _,
};
{% if context.auth_enabled %}use baukit_auth::AuthState;
{% endif %}use baukit_config::HttpConfig;
{% if context.auth_enabled %}use baukit_data_subject::consent::ConsentService;
{% endif %}use baukit_ops::TrafficGate;
use baukit_test::{
    DependencyReadinessCase, OperationFixtures, PostgresTestContainer, RouteObservabilityCase,
    TraceCapture,
};
use serde_json::Value;
use tower::ServiceExt as _;

{% if context.auth_enabled and context.platform %}use crate::support::organization_hub;
{% endif %}{% if context.worker %}use crate::support::outbound_job;
{% endif %}use crate::support::{
    database,
    failing::FailingItemRepository,
    openapi_responses::conforming,
    owner_scoping,
    ports::{self, TestItems, TestPorts},
    telemetry::{CAPTURE_LOCK, prometheus_handle, service_info},
};
{% if context.auth_enabled %}use crate::support::{
    erasure, failing, permissions,
    ports::{TestConsent, TestUsers, test_consent, test_credentials, test_pending_actions},
    sessions::{self, AUDIENCE},
};
{% endif %}
use {{ context.app_crate }}_api::ApiState;
{% if context.auth_enabled %}use {{ context.app_crate }}_api::access::access_table;
{% endif %}use {{ context.app_crate }}_api::map_limit_error;
use {{ context.app_crate }}_api::openapi_document;
use {{ context.app_crate }}_api::router;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::ConsentConfig;
{% endif %}use {{ context.app_crate }}_bin::InMemoryItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::ProductConfig;
{% endif %}use {{ context.app_crate }}_bin::operations_router;
use {{ context.app_crate }}_domain::limits::{LimitError, check_range};
{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
const ZERO_ID: &str = "00000000-0000-0000-0000-000000000000";

#[tokio::test]
{% if context.auth_enabled %}#[ignore = "requires Docker PostgreSQL"]
{% endif %}async fn health_and_metrics_conform_to_baukit() -> Result<(), Box<dyn Error>> {
    let prometheus = prometheus_handle()?;
    let items = ports::test_items();
{% if context.auth_enabled %}    let fixture = erasure::erasure_fixture().await?;
    let users = ports::test_users();
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
{% endif %}    let api = router(
        ApiState::<TestPorts> {
            items: items.clone(),
{% if context.auth_enabled %}            users,
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
{% endif %}        },
{% if context.auth_enabled %}        access_table()?,
{% endif %}        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let api = conforming(api, api_document()?);
    let request = Request::builder().method(Method::GET).uri("/items");
{% if context.auth_enabled %}    let token = sessions::token(&issuer, "conformance-user")?;
    let request = request.header(
        axum::http::header::AUTHORIZATION,
        baukit_test::authorization_header(&token)?,
    );
{% endif %}    let response = api.clone().oneshot(request.body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::OK);
{% if context.worker %}    let requeue = Request::post(baukit_ops::jobs_admin::REQUEUE_PATH)
        .header(header::AUTHORIZATION, "Bearer any-token")
        .body(Body::empty())?;
    let response = api.oneshot(requeue).await?;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "the public API must not expose requeue"
    );
{% endif %}
    let (ops, readiness) = operations_router(
        items,
        service_info().telemetry_identity().clone(),
        prometheus.clone(),
        baukit_ops::ExemplarStore::new(&[]),
        TrafficGate::new(),
    )?;
    baukit_test::assert_ops_router_conformance(&ops, &readiness).await;
    baukit_test::assert_metrics_conformance(prometheus.render(), true);
    Ok(())
}

#[tokio::test]
{% if context.auth_enabled %}#[ignore = "requires Docker PostgreSQL"]
{% endif %}async fn json_rejections_keep_their_protocol_statuses() -> Result<(), Box<dyn Error>> {
{% if context.auth_enabled %}    let fixture = erasure::erasure_fixture().await?;
    let users = ports::test_users();
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
    let token = sessions::token(&issuer, "json-test-user")?;
{% endif %}    let config = HttpConfig {
        body_size_limit: 64,
        ..HttpConfig::default()
    };
    let app = router(
        ApiState::<TestPorts> {
            items: ports::test_items(),
{% if context.auth_enabled %}            users,
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
{% endif %}        },
{% if context.auth_enabled %}        access_table()?,
{% endif %}        &config,
        baukit_config::Environment::Local,
    )?;
    let app = conforming(app, api_document()?);

    let oversized_body = [r#"{"name":""#, &"x".repeat(64), r#""}"#].concat();
    for (content_type, body, status, code) in [
        (
            Some("application/json"),
            "{".to_owned(),
            StatusCode::BAD_REQUEST,
            "invalid_json",
        ),
        (
            None,
            r#"{"name":"item"}"#.to_owned(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
        ),
        (
            Some("application/json"),
            r#"{"name":1}"#.to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            Some("application/json"),
            oversized_body,
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
        ),
        (
            Some("application/json"),
            r#"{"name":"a\u0000b"}"#.to_owned(),
            StatusCode::BAD_REQUEST,
            "validation_failed",
        ),
        (
            Some("application/json"),
            r#"{"name":"item","unread":"a\u0000b"}"#.to_owned(),
            StatusCode::BAD_REQUEST,
            "validation_failed",
        ),
    ] {
        let request = Request::post("/items");
{% if context.auth_enabled %}        let request = request.header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(&token)?,
        );
{% endif %}        let request = with_content_type(request, content_type).body(Body::from(body))?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status, "{code}");
        let response_body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await?)?;
        assert_eq!(response_body["error"]["code"], code);
    }

    Ok(())
}

fn with_content_type(request: Builder, content_type: Option<&str>) -> Builder {
    match content_type {
        Some(content_type) => request.header(header::CONTENT_TYPE, content_type),
        None => request,
    }
}

/// The number at `pointer` in the schema, which the API must enforce.
fn bound(document: &Value, pointer: &str) -> Result<usize, Box<dyn Error>> {
    let number = document.pointer(pointer).and_then(Value::as_u64);
    Ok(usize::try_from(
        number.ok_or_else(|| format!("the schema has no {pointer}"))?,
    )?)
}

fn parameter_bound(
    document: &Value,
    operation: &str,
    parameter: &str,
    keyword: &str,
) -> Result<usize, Box<dyn Error>> {
    let parameters = document
        .pointer(&format!("{operation}/parameters"))
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{operation} has no parameters"))?;
    let found = parameters
        .iter()
        .find(|entry| entry["name"] == parameter)
        .ok_or_else(|| format!("{operation} does not document {parameter}"))?;
    bound(found, &format!("/schema/{keyword}"))
}

#[tokio::test]
{% if context.auth_enabled %}#[ignore = "requires Docker PostgreSQL"]
{% endif %}async fn requests_are_accepted_up_to_the_bounds_of_the_schema() -> Result<(), Box<dyn Error>> {
{% if context.auth_enabled %}    let fixture = erasure::erasure_fixture().await?;
    let users = ports::test_users();
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
    let token = sessions::token(&issuer, "bounds-user")?;
{% endif %}    let app = router(
        ApiState::<TestPorts> {
            items: ports::test_items(),
{% if context.auth_enabled %}            users,
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
{% endif %}        },
{% if context.auth_enabled %}        access_table()?,
{% endif %}        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let document = api_document()?;
    let app = conforming(app, document.clone());

    let name = "/components/schemas/SaveItemRequest/properties/name";
    let shortest = bound(&document, &format!("{name}/minLength"))?;
    let longest = bound(&document, &format!("{name}/maxLength"))?;
    let save_name = |name: String| {
        let body = serde_json::json!({"name": name}).to_string();
        Request::post("/items")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
    };
    let save = |length: usize| save_name("x".repeat(length));
    let pull =
        |limit: usize| Request::get(format!("/sync/items?limit={limit}")).body(Body::empty());
    let smallest = parameter_bound(&document, "/paths/~1sync~1items/get", "limit", "minimum")?;
    let largest = parameter_bound(&document, "/paths/~1sync~1items/get", "limit", "maximum")?;
{% if context.auth_enabled %}    let erase = |length: usize| {
        Request::delete("/me")
            .header("idempotency-key", "k".repeat(length))
            .body(Body::empty())
    };
    let header = "Idempotency-Key";
    let key_min = parameter_bound(&document, "/paths/~1me/delete", header, "minLength")?;
    let key_max = parameter_bound(&document, "/paths/~1me/delete", header, "maxLength")?;
{% endif %}
    let rejected = StatusCode::BAD_REQUEST;
    for (case, request, status) in [
        ("name too short", save(shortest - 1)?, rejected),
        ("name too long", save(longest + 1)?, rejected),
        (
            "padded name too long",
            save_name(format!("{:<1$}", "x", longest + 1))?,
            rejected,
        ),
        ("shortest name", save(shortest)?, StatusCode::CREATED),
        ("longest name", save(longest)?, StatusCode::CREATED),
        ("limit too small", pull(smallest - 1)?, rejected),
        ("limit too large", pull(largest + 1)?, rejected),
        ("smallest limit", pull(smallest)?, StatusCode::OK),
        ("largest limit", pull(largest)?, StatusCode::OK),
{% if context.auth_enabled %}        ("key too short", erase(key_min - 1)?, rejected),
        ("key too long", erase(key_max + 1)?, rejected),
        ("longest key", erase(key_max)?, StatusCode::OK),
{% endif %}    ] {
{% if context.auth_enabled %}        let mut request = request;
        request.headers_mut().insert(
            header::AUTHORIZATION,
            baukit_test::authorization_header(&token)?,
        );
{% endif %}        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn limit_errors_keep_measurements_in_http_responses() -> Result<(), Box<dyn Error>> {
    for measured in [3599, 2678401] {
        let error = check_range("intervalSeconds", measured, 3600, 2678400)
            .expect_err("value should be outside the range");
        let response = map_limit_error(error).into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024).await?)?;
        assert_eq!(body["error"]["code"], "out_of_range");
        assert_eq!(
            body["error"]["details"],
            serde_json::json!({
                "field": "intervalSeconds", "measured": measured, "minimum": 3600, "maximum": 2678400,
            })
        );
    }
    let response = map_limit_error(LimitError::Exceeded {
        reason: {{ context.app_crate }}_domain::limits::LimitReason::TextTooLong,
        field: "item.name",
        measured: 201,
        allowed: 200,
    })
    .into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024).await?)?;
    assert_eq!(body["error"]["code"], "text_too_long");
    assert_eq!(
        body["error"]["details"],
        serde_json::json!({
            "field": "item.name", "measured": 201, "allowed": 200,
        })
    );

    let error = check_range("intervalSeconds", 3600, 2678400, 3600)
        .expect_err("inverted bounds should fail");
    let response = map_limit_error(error).into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024).await?)?;
    assert_eq!(body["error"]["code"], "internal");
    assert_eq!(body["error"]["details"], serde_json::json!({}));
    Ok(())
}

#[tokio::test]
async fn in_memory_items_are_owner_scoped() -> Result<(), Box<dyn Error>> {
    owner_scoping::assert_items_are_owner_scoped(&InMemoryItemRepository::new()).await
}

#[tokio::test]
async fn in_memory_foreign_ids_act_like_unused_ones() -> Result<(), Box<dyn Error>> {
    owner_scoping::assert_a_foreign_id_acts_like_an_unused_one(&InMemoryItemRepository::new()).await
}
{% if context.auth_enabled %}
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn item_routes_deny_other_tenants_and_invalid_tokens() -> Result<(), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let issuer = baukit_test::MockOidcServer::start().await?;
{% if context.platform %}    let product = permissions::hub_config("carol", "alice").await?;
{% else %}    let product = ProductConfig::default();
{% endif %}    let document = api_document()?;
    let api = conforming(
        composed_router(&issuer, fixture.erasure.clone(), product).await?,
        document.clone(),
    );
    let token = |subject: &str| sessions::token(&issuer, subject);
    let item_id = create_item(&api, &token("alice")?, "alice-private-item").await?;
    let target = baukit_test::SecurityTarget::router(api);
    let fixtures = with_account_requests(OperationFixtures::new())
        .path_value("id", &item_id)
{% if context.platform %}        .path_value("organizationId", organization_hub::ORGANIZATION.to_string())
{% endif %}        .body("post", "/items", serde_json::json!({"name": "created"}))
        .body(
            "put",
            "/items/{id}",
            serde_json::json!({"name": "bob-overwrite"}),
        )
        .body(
            "put",
            "/me/consents/{purpose}",
            serde_json::json!({"decision": "granted", "policyVersion": "1"}),
        );
    let cross_tenant = baukit_test::assert_cross_tenant_denied(
        &document,
        &target,
        &fixtures,
        &tenant_case(token("alice")?, token("bob")?),
    )
    .await;
    assert!(!cross_tenant.probed.is_empty(), "{cross_tenant}");
    let negative = baukit_test::assert_auth_negative_suite(
        &document,
        &target,
        &fixtures,
        &baukit_test::AuthNegativeCase::new(&issuer, AUDIENCE){% if context.platform %}
            .claim("azp", sessions::OWN_CLIENT)
            .public(
                "post",
                PLATFORM_INBOUND_PATH,
                "the hub signs the body; the permission table proves that no user token opens it",
            ){% else %}.claim("azp", sessions::OWN_CLIENT){% endif %},
    )
    .await;
    assert!(!negative.probed.is_empty(), "{negative}");
    let table = permissions::table([
        baukit_test::Caller::anonymous(),
{% if context.platform %}        baukit_test::Caller::bearer("member", token("carol")?)
            .header("idempotency-key", "permission-table-member"),
{% endif %}        baukit_test::Caller::bearer("owner", token("alice")?)
            .header("idempotency-key", "permission-table-owner"),
    ]);
    baukit_test::assert_permission_table(&document, &target, &fixtures, &table).await;
    Ok(())
}

/// Another tenant asks for what `owner` has. A path value that names nothing owned is left out.
fn tenant_case(owner: String, other: String) -> baukit_test::CrossTenantCase {
    baukit_test::CrossTenantCase::new(other)
        .owner(owner)
        .leak_marker("alice-private-item")
        .exclude(
            "get",
            "/me/erasures/{operationId}",
            "erasure status is scoped to the caller's own operation id",
        )
        .exclude(
            "delete",
            "/me",
            "acts only on the caller and would end bob's session mid-probe",
        )
        .exclude(
            "put",
            "/me/consents/{purpose}",
            "purpose is a policy code, not an owned id; consent_conformance.rs proves the caller scope",
        )
        .exclude(
            "get",
            "/selectable/{type}",
            "type is no owned id; chosen_objects.rs proves that it lists only the caller's items",
        ){% if context.platform %}
        .exclude(
            "get",
            "/organizations/{organizationId}/membership",
            "the hub owns memberships; organization_membership.rs proves a second principal is denied",
        ){% endif %}
}

/// The router the binary serves, so the probes cover every layer in front of the handlers.
pub async fn composed_router(
    issuer: &baukit_test::MockOidcServer,
    erasure: erasure::FixtureErasureApi,
    product: ProductConfig,
) -> Result<axum::Router, Box<dyn Error>> {
    use {{ context.app_crate }}_bin::ApiDependencies;
    use {{ context.app_crate }}_bin::compose_api;

    let mut config = baukit_config::BaukitConfig::<ProductConfig> {
        product,
        ..Default::default()
    };
    config.product.auth.issuer = issuer.issuer().to_owned();
    AUDIENCE.clone_into(&mut config.product.auth.audience);
    config.http.cors_allowed_origins = vec!["http://localhost:5173".to_owned()];
    let verifier = Arc::new(baukit_auth::ProviderVerifier::from(
        sessions::verifier(issuer).await?,
    ));
    let items = ports::test_items();
    let pool = sqlx::PgPool::connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")?;
    let deps = ApiDependencies {
        session_keys: {{ context.app_crate }}_bin::browser_session_keys(
            pool.clone(),
            &config.product.data_keys,
            config.environment,
        )?,
        pool,
        item_service: items.clone(),
        api_state: ApiState::<TestPorts> {
            items,
            users: ports::test_users(),
            auth: AuthState::from_shared(Arc::clone(&verifier)),
            erasure,
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
        },
        auth: {% if context.mcp %}Arc::clone(&verifier){% else %}verifier{% endif %},
{% if context.mcp %}        verifier,
{% endif %}        rate_limit_store: Some(baukit_ratelimit::SharedRateLimitStore::new(
            baukit_ratelimit::InMemoryRateLimitStore::default(),
        )),
    };
    let router = compose_api(&config, &deps).await?.router;
    Ok(router.layer(axum::middleware::map_request(
        |mut request: Request<Body>| async move {
            let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 40_000));
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(peer));
            request
        },
    )))
}

async fn create_item(
    api: &axum::Router,
    token: &str,
    name: &str,
) -> Result<String, Box<dyn Error>> {
    let created = api
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/items")
                .header(
                    header::AUTHORIZATION,
                    baukit_test::authorization_header(token)?,
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::json!({ "name": name }).to_string()))?,
        )
        .await?;
    assert_eq!(created.status(), StatusCode::CREATED);
    let item: Value = serde_json::from_slice(&to_bytes(created.into_body(), usize::MAX).await?)?;
    Ok(item
        .get("id")
        .and_then(Value::as_str)
        .ok_or("created item has no id")?
        .to_owned())
}
{% endif %}
#[test]
fn plain_http_cors_origins_are_accepted_only_in_local() {
    use {{ context.app_crate }}_api::http_options;
    let config = HttpConfig {
        cors_allowed_origins: vec!["http://app.local:5173".to_owned()],
        ..HttpConfig::default()
    };
    assert!(http_options(&config, baukit_config::Environment::Local).is_ok());
    assert!(http_options(&config, baukit_config::Environment::Production).is_err());
}

{% if context.auth_enabled or context.worker %}/// No server listens on port 1, so a pool aimed there fails on refusal; a longer wait only retries.
const UNREACHABLE_POOL_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(50);

{% endif %}{% if context.auth_enabled %}/// No server listens on port 1, so the failing wiring's erasure store errors on every call.
fn unreachable_pool() -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(UNREACHABLE_POOL_ACQUIRE_TIMEOUT)
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
}

{% endif %}/// The OpenAPI document trimmed to the routes `router` serves.
fn api_document() -> Result<Value, serde_json::Error> {
    serde_json::to_value(openapi_document())
}

{% if context.platform %}/// Served by baukit-suite only when a hub is configured.
const PLATFORM_INBOUND_PATH: &str = "/platform/inbound";

{% endif %}fn product_routes_document() -> Result<Value, Box<dyn Error>> {
{% if context.platform %}    let mut document = serde_json::to_value(openapi_document())?;
    // baukit-suite serves `/platform/inbound`, and `compose_api` mounts it only when a hub is configured.
{% if context.auth_enabled %}    // It also merges the organization route; organization_membership.rs runs the same check on it.
{% endif %}    let paths = document
        .get_mut("paths")
        .and_then(Value::as_object_mut)
        .ok_or("the OpenAPI document has no paths")?;
    paths.remove(PLATFORM_INBOUND_PATH);
{% if context.auth_enabled %}    paths.remove("/organizations/{organizationId}/membership");
{% endif %}    Ok(document)
{% else %}    let document = openapi_document();
    Ok(serde_json::to_value(document)?)
{% endif %}}

{% if context.auth_enabled %}/// Paths, queries and bodies that the account routes accept.
fn with_account_requests(fixtures: OperationFixtures) -> OperationFixtures {
    let next_week = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(7 * 24);
    fixtures
        .path_value("operationId", ZERO_ID)
        .path_value("purpose", "analytics")
        .path_value("type", "item")
        .query(
            "get",
            "/me/activity",
            "from=2026-01-01T00:00:00Z&to=2026-01-02T00:00:00Z",
        )
        .body(
            "post",
            "/api-tokens",
            serde_json::json!({
                "name": "fixture",
                "permissions": ["items:read"],
                "expiresInDays": 1,
            }),
        )
        .body(
            "patch",
            "/agent-grants/{id}",
            serde_json::json!({
                "permissions": ["items:read"],
                "expiresAt": next_week.to_string(),
            }),
        )
}

{% endif %}{% if context.auth_enabled %}/// Serves the requests that `is_other` picks on `other` and the rest on `accounts`.
fn split(
    accounts: axum::Router,
    other: axum::Router,
    is_other: fn(&Request<Body>) -> bool,
) -> axum::Router {
    axum::Router::new().fallback(move |request: Request<Body>| {
        let router = if is_other(&request) {
            other.clone()
        } else {
            accounts.clone()
        };
        router.oneshot(request)
    })
}

/// An erasure ends the account of the probes, and each route behind it would answer before its handler runs. So these
/// two routes get an account of their own.
fn is_account_erasure(request: &Request<Body>) -> bool {
    let path = request.uri().path();
    path.starts_with("/me/erasures/") || (path == "/me" && request.method() == Method::DELETE)
}

/// The only route whose own port is the user lookup.
fn is_profile(request: &Request<Body>) -> bool {
    request.uri().path() == "/me" && request.method() == Method::GET
}

fn router_on_working_ports(
    auth: &AuthState<baukit_auth::ProviderVerifier>,
    erasure: erasure::FixtureErasureApi,
) -> Result<axum::Router, Box<dyn Error>> {
    Ok(router(
        ApiState::<TestPorts> {
            items: ports::test_items(),
            users: ports::test_users(),
            auth: auth.clone(),
            erasure,
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
        },
        access_table()?,
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?)
}

/// Every port fails except `users` and the store of `erasure`, which the caller chooses. Each account route asks these
/// two first. If they fail, it answers 5xx before it asks its own port, and a handler that hides the failure of that
/// port passes.
fn router_on_failing_ports(
    auth: &AuthState<baukit_auth::ProviderVerifier>,
    users: UserService<TestUsers>,
    erasure: erasure::FixtureErasureApi,
) -> Result<axum::Router, Box<dyn Error>> {
    Ok(router(
        ApiState::<TestPorts> {
            items: ports::sim_item_service(TestItems::Failing(FailingItemRepository)),
            users,
            auth: auth.clone(),
            erasure,
            consent: ConsentService::new(
                TestConsent::Failing(failing::FailingConsentStore),
                ConsentConfig::default().policy()?,
            ),
            credentials: failing::failing_credentials()?,
            pending_actions: failing::failing_pending_actions()?,
            activity: failing::failing_activity(),
        },
        access_table()?,
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?)
}

{% endif %}/// Every route is probed twice: once on working ports for its span and access line, and once on
/// ports that fail every call, which forces the 5xx and its ERROR line without a test-only route.
#[tokio::test]
{% if context.auth_enabled %}#[ignore = "requires Docker PostgreSQL"]
{% endif %}async fn every_route_traces_logs_and_reports_a_forced_failure() -> Result<(), Box<dyn Error>> {
    let _serial = CAPTURE_LOCK.lock().await;
    let _global = prometheus_handle()?;
    let capture = TraceCapture::install();
{% if context.auth_enabled %}    let kept_account = erasure::erasure_fixture().await?;
    let erased_account = erasure::erasure_fixture().await?;
    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
    let auth = AuthState::new(verifier.into());
    let token = sessions::token(&issuer, "observed-user")?;
    let failing_users =
        || UserService::new(Arc::new(TestUsers::Failing(failing::FailingUserRepository)));
    let healthy = split(
        router_on_working_ports(&auth, kept_account.erasure.clone())?,
        router_on_working_ports(&auth, erased_account.erasure.clone())?,
        is_account_erasure,
    );
    let failing = split(
        split(
            router_on_failing_ports(&auth, ports::test_users(), kept_account.erasure.clone())?,
            router_on_failing_ports(&auth, failing_users(), kept_account.erasure.clone())?,
            is_profile,
        ),
        router_on_failing_ports(
            &auth,
            failing_users(),
            erasure::erasure_api(unreachable_pool()?)?,
        )?,
        is_account_erasure,
    );
{% else %}    let healthy = router(
        ApiState::<TestPorts> {
            items: ports::test_items(),
        },
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let failing = router(
        ApiState::<TestPorts> {
            items: ports::sim_item_service(TestItems::Failing(FailingItemRepository)),
        },
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
{% endif %}    let fixtures = {% if context.auth_enabled %}with_account_requests(OperationFixtures::new()){% else %}OperationFixtures::new(){% endif %}
        .path_value("id", ZERO_ID)
        .body("post", "/items", serde_json::json!({"name": "observed"}))
        .body("put", "/items/{id}", serde_json::json!({"name": "renamed"})){% if context.auth_enabled %}
        .body(
            "put",
            "/me/consents/{purpose}",
            serde_json::json!({"decision": "granted", "policyVersion": "1"}),
        )
        .header("authorization", format!("Bearer {token}"))
        .header("idempotency-key", "route-observability-erasure"){% endif %};
    let report = baukit_test::assert_route_observability(
        &product_routes_document()?,
        &capture,
        &fixtures,
        &RouteObservabilityCase::new(
            conforming(healthy, api_document()?),
            conforming(failing, api_document()?),
        ){% if context.auth_enabled %}
        .without_forced_failure(
            "get",
            "/permissions",
            "lists the permissions that the code declares and asks no port",
        ){% endif %},
    )
    .await;
    assert!(!report.forced_failures.is_empty());
    baukit_test::assert_log_hygiene(&capture.log_lines());
    Ok(())
}

/// Sends one bodyless request per documented operation and needs its `http.request` span.
/// Routes behind auth answer 401 here, and the span must still be there.
#[tokio::test]
async fn every_documented_route_is_traced() -> Result<(), Box<dyn Error>> {
    let _serial = CAPTURE_LOCK.lock().await;
    let _global = prometheus_handle()?;
    let capture = TraceCapture::install();
{% if context.auth_enabled %}    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
{% endif %}    let app = router(
        ApiState::<TestPorts> {
            items: ports::test_items(),
{% if context.auth_enabled %}            users: ports::test_users(),
            auth: AuthState::new(verifier.into()),
            erasure: erasure::erasure_api(unreachable_pool()?)?,
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
{% endif %}        },
{% if context.auth_enabled %}        access_table()?,
{% endif %}        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let app = conforming(app, api_document()?);
    let traced =
        baukit_test::assert_routes_traced(&app, &product_routes_document()?, &capture).await;
    assert!(
        !traced.is_empty(),
        "the OpenAPI document lists the product routes"
    );
    Ok(())
}

async fn start_postgres() -> Result<PostgresTestContainer, Box<dyn Error>> {
    // Stops and restarts the server, so it cannot share one.
    Ok(database::options()?
        .with_own_container()
        .with_stable_host_port()
        .start()
        .await?)
}

async fn app_pool(postgres: &PostgresTestContainer) -> Result<sqlx::PgPool, Box<dyn Error>> {
    Ok(sqlx::postgres::PgPoolOptions::new()
        .min_connections(0)
        .acquire_timeout(Duration::from_secs(1))
        .connect(database::app_url(postgres)?)
        .await?)
}

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; stops PostgreSQL under a live pool"]
async fn readiness_names_the_item_repository_through_a_postgres_outage()
-> Result<(), Box<dyn Error>> {
    let postgres = start_postgres().await?;
    let items = ports::postgres_items(app_pool(&postgres).await?);
    let (ops, _readiness) = operations_router(
        items,
        service_info().telemetry_identity().clone(),
        prometheus_handle()?,
        baukit_ops::ExemplarStore::new(&[]),
        TrafficGate::new(),
    )?;
    baukit_test::assert_dependency_readiness(
        &ops,
        &DependencyReadinessCase::new("item_repository"),
        &postgres.fault()?,
    )
    .await;
    Ok(())
}
{% if context.worker %}
#[tokio::test]
#[ignore = "requires a reachable Docker daemon; runs the worker against PostgreSQL"]
async fn an_item_request_traces_into_its_job_and_the_outbound_call() -> Result<(), Box<dyn Error>> {
    use baukit_jobs::JobHandler as _;
    use outbound_job::{OutboundJob, run_until_drained};

    use {{ context.app_crate }}_ports::ITEM_CREATED_JOB_TYPE;
    use {{ context.app_crate }}_worker::WorkerJobHandler;

    let _serial = CAPTURE_LOCK.lock().await;
    let prometheus = prometheus_handle()?;
    let capture = TraceCapture::install();
    let postgres = start_postgres().await?;
    let pool = app_pool(&postgres).await?;
{% if context.auth_enabled %}    let issuer = baukit_test::MockOidcServer::start().await?;
    let verifier = sessions::verifier(&issuer).await?;
    let token = sessions::token(&issuer, "traced-user")?;
    baukit_erasure::test_support::started_hash_keys(&pool).await?;
{% endif %}    let api = router(
        ApiState::<TestPorts> {
            items: ports::postgres_items(pool.clone()),
{% if context.auth_enabled %}            users: ports::test_users(),
            auth: AuthState::new(verifier.into()),
            erasure: erasure::erasure_api(pool.clone())?,
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
{% endif %}        },
{% if context.auth_enabled %}        access_table()?,
{% endif %}        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    let request = Request::post("/items")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-request-id", "trace-continuity"){% if context.auth_enabled %}
        .header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(&token)?,
        ){% endif %}
        .body(Body::from(
            serde_json::json!({"name": "traced"}).to_string(),
        ))?;
    assert_eq!(api.oneshot(request).await?.status(), StatusCode::CREATED);

    let handler = Arc::new(WorkerJobHandler::new(
        {{ context.app_crate }}_bin::maintenance(&pool),
        baukit_jobs::PostgresJobStore::new(pool.clone()),
    )?);
    let _initial = handler
        .maintenance()
        .enqueue_initial(jiff::Timestamp::now())
        .await?;
    let job_types = handler.job_types();
    let receiver = baukit_test::ScriptedWebhookReceiver::start().await?;
    run_until_drained(
        &pool,
        Arc::new(OutboundJob::new(handler, &receiver.url("/hook"))?),
    )
    .await?;

    let spans = capture.finished_spans();
    let traceparents: Vec<String> = receiver
        .received_requests()
        .iter()
        .filter_map(|request| request.header("traceparent").map(str::to_owned))
        .collect();
    baukit_test::assert_trace_continuity(
        &spans,
        &baukit_test::TraceContinuityCase::new("POST /items", ITEM_CREATED_JOB_TYPE),
        &traceparents,
    );
    baukit_test::assert_job_observability(job_types, &spans, &prometheus.render());
    baukit_test::assert_log_hygiene(&capture.log_lines());
    Ok(())
}

/// Runs one job of every registered kind on an in-memory queue and needs its `job` span.
/// The handler's own database is unreachable, so jobs that touch it fail; the span still counts.
#[tokio::test]
async fn every_job_kind_is_traced() -> Result<(), Box<dyn Error>> {
    use {{ context.app_crate }}_worker::WorkerJobHandler;

    let _serial = CAPTURE_LOCK.lock().await;
    let _global = prometheus_handle()?;
    let capture = TraceCapture::install();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(UNREACHABLE_POOL_ACQUIRE_TIMEOUT)
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")?;
    let handler = Arc::new(WorkerJobHandler::new(
        {{ context.app_crate }}_bin::maintenance(&pool),
        baukit_jobs::PostgresJobStore::new(pool),
    )?);
    let traced = baukit_test::assert_jobs_traced(handler, &[], &capture).await;
    assert!(!traced.is_empty(), "the worker registers job kinds");
    Ok(())
}
{% endif %}