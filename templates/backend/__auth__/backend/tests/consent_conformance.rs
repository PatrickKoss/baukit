use std::{error::Error, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use baukit_auth::AuthState;
use baukit_config::HttpConfig;
use baukit_test::MockOidcServer;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::support::{
    erasure,
    ports::{self, InMemoryPorts, test_consent, test_credentials, test_pending_actions},
    sessions,
};

use {{ context.app_crate }}_api::ApiPorts;
use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::EXPORT_CATEGORIES;
use {{ context.app_crate }}_api::ErasureApi;
use {{ context.app_crate }}_api::access::access_table;
use {{ context.app_crate }}_api::router;
use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_services::UserService;

const BODY_LIMIT: usize = 1024 * 1024;

struct Reply {
    status: StatusCode,
    body: Value,
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    gpc: bool,
    body: Option<Value>,
) -> Result<Reply, Box<dyn Error>> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(token)?,
        );
    }
    if gpc {
        request = request.header("sec-gpc", "1");
    }
    let request = match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?,
        None => request.body(Body::empty())?,
    };
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), BODY_LIMIT).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Reply { status, body })
}

/// The router and the erasure fixture that owns its PostgreSQL container; drop both together.
type App = (Router, erasure::ErasureFixture);

async fn app(issuer: &MockOidcServer) -> Result<App, Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let verifier = sessions::verifier(issuer).await?;
    let app = router(
        ApiState::<InMemoryPorts> {
            items: ports::sim_item_service(Arc::new(InMemoryItemRepository::new())),
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::new(verifier.into()),
            erasure: fixture.erasure.clone(),
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
        },
        access_table()?,
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    Ok((app, fixture))
}

fn decision(value: &str) -> Value {
    json!({ "decision": value, "policyVersion": "1" })
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn consent_routes_are_scoped_to_the_caller() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture) = app(&issuer).await?;
    let alice = sessions::session(&issuer, "consent-alice")?;
    let bob = sessions::session(&issuer, "consent-bob")?;

    let granted = send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        Some(alice.access_token()),
        false,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);

    for path in ["/me/consents", "/me/consents/history"] {
        let reply = send(
            &app,
            Method::GET,
            path,
            Some(bob.access_token()),
            false,
            None,
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        let rows = reply
            .body
            .get("consents")
            .or_else(|| reply.body.get("records"));
        assert_eq!(rows, Some(&json!([])), "{path} leaked another account");
    }

    let own = send(
        &app,
        Method::GET,
        "/me/consents",
        Some(alice.access_token()),
        false,
        None,
    )
    .await?;
    assert_eq!(own.body["policyVersion"], "1");
    assert_eq!(own.body["exempt"], json!(["necessary"]));
    assert_eq!(own.body["consents"][0]["purpose"], "analytics");
    assert_eq!(own.body["consents"][0]["decision"], "granted");

    for path in ["/me/consents", "/me/consents/history"] {
        let reply = send(&app, Method::GET, path, None, false, None).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let anonymous = send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        None,
        false,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn sec_gpc_withdraws_sale_share_and_analytics() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture) = app(&issuer).await?;
    let alice = sessions::session(&issuer, "consent-gpc")?;
    let token = Some(alice.access_token());

    send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        token,
        false,
        Some(decision("granted")),
    )
    .await?;
    let items = send(&app, Method::GET, "/items", token, true, None).await?;
    assert_eq!(items.status, StatusCode::OK);

    let state = send(&app, Method::GET, "/me/consents", token, false, None).await?;
    let consents = state.body["consents"].as_array().ok_or("no consents")?;
    let mut withdrawn: Vec<&str> = consents
        .iter()
        .filter(|record| {
            record["decision"] == "withdrawn" && record["source"] == "global_privacy_control"
        })
        .filter_map(|record| record["purpose"].as_str())
        .collect();
    withdrawn.sort_unstable();
    assert_eq!(withdrawn, ["analytics", "sale", "share"]);

    let conflict = send(
        &app,
        Method::PUT,
        "/me/consents/sale",
        token,
        true,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(
        conflict.body["error"]["code"],
        "consent_global_privacy_control_conflict"
    );

    let exempt = send(
        &app,
        Method::PUT,
        "/me/consents/necessary",
        token,
        false,
        Some(decision("withdrawn")),
    )
    .await?;
    assert_eq!(exempt.status, StatusCode::CONFLICT);
    assert_eq!(exempt.body["error"]["code"], "consent_purpose_exempt");
    Ok(())
}

fn export_validator() -> Result<jsonschema::Validator, Box<dyn Error>> {
    let schema: Value = serde_json::from_str(baukit_data_subject::EXPORT_SCHEMA)?;
    Ok(jsonschema::draft202012::new(&schema)?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn export_returns_only_the_callers_data_in_the_documented_format()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture) = app(&issuer).await?;
    let alice = sessions::session(&issuer, "export-alice")?;
    let bob = sessions::session(&issuer, "export-bob")?;
    for (token, name) in [(&alice, "alice item"), (&bob, "bob item")] {
        let created = send(
            &app,
            Method::POST,
            "/items",
            Some(token.access_token()),
            false,
            Some(json!({ "name": name })),
        )
        .await?;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    }
    let granted = send(
        &app,
        Method::PUT,
        "/me/consents/analytics",
        Some(alice.access_token()),
        false,
        Some(decision("granted")),
    )
    .await?;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);

    let export = send(
        &app,
        Method::GET,
        "/me/export",
        Some(alice.access_token()),
        false,
        None,
    )
    .await?;
    assert_eq!(export.status, StatusCode::OK, "{}", export.body);
    export_validator()?
        .validate(&export.body)
        .map_err(|error| error.to_string())?;
    assert_eq!(export.body["formatVersion"], "1");
    let names: Vec<&str> = export.body["categories"]
        .as_array()
        .ok_or("categories is not an array")?
        .iter()
        .filter_map(|category| category["category"].as_str())
        .collect();
    assert_eq!(names, EXPORT_CATEGORIES);
    let categories = &export.body["categories"];
    assert_eq!(categories[0]["records"][0]["subject"], "export-alice");
    assert_eq!(categories[1]["records"].as_array().map(Vec::len), Some(1));
    assert_eq!(categories[1]["records"][0]["name"], "alice item");
    assert_eq!(categories[2]["records"][0]["purpose"], "analytics");
    assert_eq!(categories[2]["records"][0]["decision"], "granted");

    let anonymous = send(&app, Method::GET, "/me/export", None, false, None).await?;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// [`InMemoryPorts`] with the audit chain in the fixture's PostgreSQL.
enum AuditedPorts {}

impl ApiPorts for AuditedPorts {
    type Items = InMemoryItemRepository;
    type Clock = baukit_test::SimClock;
    type SecretRng = baukit_test::SeededSecretRng;
    type Users = InMemoryUserRepository;
    type IdentityDeleter = <InMemoryPorts as ApiPorts>::IdentityDeleter;
    type ProductErasure = <InMemoryPorts as ApiPorts>::ProductErasure;
    type AuditEvents = baukit_audit::PostgresAuditEvents;
    type Consent = <InMemoryPorts as ApiPorts>::Consent;
    type ApiTokens = <InMemoryPorts as ApiPorts>::ApiTokens;
    type ClientGrants = <InMemoryPorts as ApiPorts>::ClientGrants;
    type SelectableObjects = <InMemoryPorts as ApiPorts>::SelectableObjects;
    type PendingActions = <InMemoryPorts as ApiPorts>::PendingActions;
    type Activity = <crate::support::ports::InMemoryPorts as ApiPorts>::Activity;
    type ActivityLabels = <crate::support::ports::InMemoryPorts as ApiPorts>::ActivityLabels;
}

async fn audited_app(
    issuer: &MockOidcServer,
) -> Result<(Router, erasure::ErasureFixture, sqlx::PgPool), Box<dyn Error>> {
    let fixture = erasure::erasure_fixture().await?;
    let pool = fixture.erasure.service.store().pool().clone();
    let audit = baukit_audit::PostgresAuditEvents::new(
        pool.clone(),
        baukit_audit::TenantId::new("export-audit")?,
    );
    let verifier = sessions::verifier(issuer).await?;
    let app = router(
        ApiState::<AuditedPorts> {
            items: ports::sim_item_service(Arc::new(InMemoryItemRepository::new())),
            users: UserService::new(Arc::new(InMemoryUserRepository::new())),
            auth: AuthState::new(verifier.into()),
            erasure: ErasureApi {
                service: fixture.erasure.service.clone().with_audit_events(audit),
                product: Arc::clone(&fixture.erasure.product),
            },
            consent: test_consent()?,
            credentials: test_credentials()?,
            pending_actions: test_pending_actions()?,
            activity: crate::support::ports::test_activity(),
        },
        access_table()?,
        &HttpConfig::default(),
        baukit_config::Environment::Local,
    )?;
    Ok((app, fixture, pool))
}

/// The `data_exported` entries `account` is both the subject and the actor of.
async fn exported_entries(pool: &sqlx::PgPool, account: &str) -> Result<i64, Box<dyn Error>> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_entries e \
         JOIN baukit_audit_subjects s ON s.tenant_id = e.tenant_id AND s.subject = e.subject \
         WHERE e.tenant_id = 'export-audit' AND e.event_type = 'data_exported' AND s.external_id = $1 \
         AND e.payload -> 'actor' ->> 'subject' = s.subject::text",
    )
    .bind(account)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn export_writes_one_data_exported_entry_for_the_caller_only() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let (app, _fixture, pool) = audited_app(&issuer).await?;
    let alice = sessions::session(&issuer, "audit-alice")?;
    let bob = sessions::session(&issuer, "audit-bob")?;

    let export = send(
        &app,
        Method::GET,
        "/me/export",
        Some(alice.access_token()),
        false,
        None,
    )
    .await?;
    assert_eq!(export.status, StatusCode::OK, "{}", export.body);
    assert_eq!(exported_entries(&pool, "audit-alice").await?, 1);
    assert_eq!(exported_entries(&pool, "audit-bob").await?, 0);

    let export = send(
        &app,
        Method::GET,
        "/me/export",
        Some(bob.access_token()),
        false,
        None,
    )
    .await?;
    assert_eq!(export.status, StatusCode::OK, "{}", export.body);
    assert!(
        !export.body.to_string().contains("audit-alice"),
        "{}",
        export.body
    );
    assert_eq!(exported_entries(&pool, "audit-bob").await?, 1);
    assert_eq!(exported_entries(&pool, "audit-alice").await?, 1);
    Ok(())
}
