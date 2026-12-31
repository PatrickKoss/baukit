use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    extract::Request,
    http::{Method, StatusCode},
    middleware::{self, Next},
    response::IntoResponse as _,
    routing::get,
};
use baukit_auth::{
    AuthState, IdentityVerifier, Principal, VerificationError,
    access::{Access, AccessTable, Permission, Route, enforce_access},
    client_grant::{
        ClientGrantService, GrantCheck, GrantOwner, GrantOwnerError, ManageUrl, check_client_grant,
    },
    establish_principal,
};
use baukit_test::{
    AccessTableCaller, AccessTableReport, AccessTableViolations, InMemoryClientGrantStore,
    check_access_table, check_access_table_with_callers,
};
use serde_json::json;
use utoipa::openapi::OpenApi;
use uuid::Uuid;

const NOTES_READ: Permission = Permission::new("notes:read");
const NOTES_WRITE: Permission = Permission::new("notes:write");
const PAGES_FETCH: Permission = Permission::new("pages:fetch");
const NOTE: &str = "/v1/notes/{noteId}";
const EXPORT: &str = "/v1/me/export";
const FILES: &str = "/files/{*path}";
const HEALTH: &str = "/healthz";
const ROUTES: &[Route] = &[
    (Method::GET, NOTE, Access::Granted(&[NOTES_READ])),
    (
        Method::PUT,
        NOTE,
        Access::Granted(&[NOTES_WRITE, PAGES_FETCH]),
    ),
    (Method::GET, EXPORT, Access::SessionOnly),
    (Method::GET, FILES, Access::Granted(&[NOTES_READ])),
    (Method::GET, HEALTH, Access::Public),
];

async fn answer() -> StatusCode {
    StatusCode::NO_CONTENT
}

fn document() -> OpenApi {
    serde_json::from_value(json!({
        "openapi": "3.1.0",
        "info": {"title": "Notes", "version": "1.0.0"},
        "paths": {
            NOTE: {"get": {"responses": {}}, "put": {"responses": {}}},
            EXPORT: {"get": {"responses": {}}},
        },
    }))
    .expect("document")
}

fn table(routes: &[Route]) -> AccessTable {
    AccessTable::new(routes, &document()).expect("access table")
}

struct RejectingVerifier;

impl IdentityVerifier for RejectingVerifier {
    async fn verify(&self, _token: &str) -> Result<Principal, VerificationError> {
        Err(VerificationError::InvalidJwk)
    }
}

fn guarded(routes: Router) -> Router {
    routes
        .route_layer(middleware::from_fn_with_state(
            table(ROUTES),
            enforce_access,
        ))
        .layer(middleware::from_fn_with_state(
            AuthState::new(RejectingVerifier),
            establish_principal,
        ))
}

fn routes() -> Router {
    Router::new()
        .route(NOTE, get(answer).put(answer))
        .route(EXPORT, get(answer))
        .route(FILES, get(answer))
        .route(HEALTH, get(answer))
}

async fn check(
    router: Router,
    rules: &[Route],
) -> Result<AccessTableReport, AccessTableViolations> {
    check_access_table(&router, &table(rules), &document()).await
}

async fn violations(router: Router, rules: &[Route]) -> Vec<String> {
    check(router, rules)
        .await
        .expect_err("a violation")
        .violations()
        .to_vec()
}

#[tokio::test]
async fn a_router_with_every_route_inside_the_layer_passes() {
    let report = check(guarded(routes()), ROUTES).await.expect("report");
    assert_eq!(
        report,
        AccessTableReport {
            guarded: vec![
                "GET /files/{*path}".to_owned(),
                "GET /v1/me/export".to_owned(),
                "GET /v1/notes/{noteId}".to_owned(),
                "PUT /v1/notes/{noteId}".to_owned(),
            ],
            public: vec!["GET /healthz".to_owned()],
            unasked: Vec::new(),
        }
    );
}

#[tokio::test]
async fn a_route_whose_handler_forgets_to_ask_is_named() {
    const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();
    const RULES: &[Route] = &[
        (Method::GET, NOTE, Access::Granted(&[NOTES_READ])),
        (Method::PUT, NOTE, Access::AsksFirst(&[NOTES_DELETE])),
        (Method::GET, EXPORT, Access::SessionOnly),
    ];
    let answering = |status: StatusCode| {
        Router::new()
            .route(NOTE, get(answer).put(async move || status))
            .route(EXPORT, get(answer))
            .route_layer(middleware::from_fn_with_state(table(RULES), enforce_access))
            .layer(middleware::from_fn_with_state(
                AuthState::new(RejectingVerifier),
                establish_principal,
            ))
    };
    let named = "PUT /v1/notes/{noteId}";
    let check =
        async |status| check_access_table(&answering(status), &table(RULES), &document()).await;

    let wrong = check(StatusCode::NO_CONTENT)
        .await
        .expect_err("a violation");
    assert_eq!(
        wrong.violations(),
        [format!(
            "{named}: an API token that has to ask first: \
             expected 202, 404 or must_ask_first, got 204"
        )]
    );
    for status in [StatusCode::ACCEPTED, StatusCode::NOT_FOUND] {
        let report = check(status).await.expect("the handler asks");
        assert!(report.unasked.is_empty());
    }
    for status in [
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::SERVICE_UNAVAILABLE,
    ] {
        let report = check(status).await.expect("no violation");
        assert_eq!(report.unasked, [named]);
    }
}

#[tokio::test]
async fn a_handler_outside_the_layer_is_named() {
    let inside = Router::new()
        .route(EXPORT, get(answer))
        .route(FILES, get(answer))
        .route(HEALTH, get(answer));
    let router = guarded(inside).route(NOTE, get(answer).put(answer));
    assert_eq!(
        violations(router, ROUTES).await,
        [
            "GET /v1/notes/{noteId}: without a credential: expected 401, got 204",
            "GET /v1/notes/{noteId}: an API token without notes:read: expected 403 permission_denied, got 204",
            "PUT /v1/notes/{noteId}: without a credential: expected 401, got 204",
            "PUT /v1/notes/{noteId}: an API token without notes:write: expected 403 permission_denied, got 204",
            "PUT /v1/notes/{noteId}: an API token without pages:fetch: expected 403 permission_denied, got 204",
        ]
    );
}

#[tokio::test]
async fn a_router_that_enforces_a_weaker_rule_is_named() {
    const STRICT: &[Route] = &[
        (Method::GET, NOTE, Access::Granted(&[NOTES_READ])),
        (
            Method::PUT,
            NOTE,
            Access::Granted(&[NOTES_WRITE, PAGES_FETCH, NOTES_READ]),
        ),
        (Method::GET, EXPORT, Access::SessionOnly),
        (Method::GET, FILES, Access::SessionOnly),
    ];
    assert_eq!(
        violations(guarded(routes()), STRICT).await,
        [
            "GET /files/{*path}: an API token with every permission: expected 403 permission_denied, got 204",
            "PUT /v1/notes/{noteId}: an API token without notes:read: expected 403 permission_denied, got 204",
        ]
    );
}

#[tokio::test]
async fn a_403_from_something_else_does_not_count() {
    let router = routes().layer(middleware::from_fn(async |_: Request, _: Next| {
        StatusCode::FORBIDDEN
    }));
    let violations = violations(router, ROUTES).await;
    assert!(
        violations.contains(
            &"GET /v1/me/export: an API token with every permission: expected 403 permission_denied, got 403"
                .to_owned()
        ),
        "{violations:?}"
    );
}

#[tokio::test]
async fn the_router_keeps_its_client_grant_check() {
    struct NoAccounts;

    impl GrantOwner for NoAccounts {
        async fn owner_of(&self, _: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
            Err(GrantOwnerError::new("no lookup expected"))
        }
    }

    let grants = ClientGrantService::new(Arc::new(InMemoryClientGrantStore::new()), &[]);
    let check = GrantCheck::new(
        grants.expect("grants"),
        Arc::new(NoAccounts),
        ManageUrl::new("https://app.example/settings").expect("address"),
    );
    let router = routes()
        .route_layer(middleware::from_fn_with_state(
            table(ROUTES),
            enforce_access,
        ))
        .route_layer(middleware::from_fn_with_state(check, check_client_grant))
        .layer(middleware::from_fn_with_state(
            AuthState::new(RejectingVerifier),
            establish_principal,
        ));
    let report = check_access_table(&router, &table(ROUTES), &document()).await;
    assert_eq!(report.expect("every route refuses").guarded.len(), 4);
}

#[tokio::test]
async fn a_route_the_router_lacks_and_an_operation_without_a_rule_are_named() {
    const OTHER: &[Route] = &[(Method::GET, "/v1/missing", Access::Granted(&[NOTES_READ]))];
    let empty = AccessTable::new(OTHER, &OpenApi::default()).expect("table");
    let error = check_access_table(&guarded(routes()), &empty, &document())
        .await
        .expect_err("violations");
    let text = error.to_string();
    assert!(
        text.contains("PUT /v1/notes/{noteId}: the document has it, the table does not"),
        "{text}"
    );
    assert!(
        text.contains("GET /v1/missing: without a credential: expected 401, got 404"),
        "{text}"
    );
}

/// Allows one write per account, in front of the access rules.
fn one_write_per_account(routes: Router) -> Router {
    let writers = Arc::new(Mutex::new(BTreeSet::new()));
    routes.layer(middleware::from_fn(move |request: Request, next: Next| {
        let writers = Arc::clone(&writers);
        async move {
            let account = request.extensions().get::<Principal>().cloned();
            if let Some(account) = account.filter(|_| request.method() == Method::PUT) {
                let first = writers
                    .lock()
                    .expect("writers")
                    .insert(account.subject().to_owned());
                if !first {
                    return StatusCode::TOO_MANY_REQUESTS.into_response();
                }
            }
            next.run(request).await
        }
    }))
}

#[tokio::test]
async fn a_router_with_a_write_quota_per_account_passes_with_a_caller_for_each_request() {
    let (table, document) = (table(ROUTES), document());

    let shared = check_access_table(&one_write_per_account(guarded(routes())), &table, &document)
        .await
        .expect_err("the second write of one account");
    assert_eq!(shared.violations().len(), 1, "{shared}");
    assert!(
        shared.violations()[0].starts_with(
            "PUT /v1/notes/{noteId}: an API token without pages:fetch: expected 403 permission_denied, got 429"
        ),
        "{shared}"
    );

    let mut callers = 0_u128;
    let report = check_access_table_with_callers(
        &one_write_per_account(guarded(routes())),
        &table,
        &document,
        async || {
            callers += 1;
            AccessTableCaller {
                subject: format!("account-{callers}"),
                owner_id: Uuid::from_u128(callers),
            }
        },
    )
    .await
    .expect("every route refuses");
    assert_eq!(report.guarded.len(), 4);
    assert_eq!(callers, 5);
}

#[tokio::test]
async fn a_caller_for_each_request_still_finds_a_handler_outside_the_layer() {
    let error =
        check_access_table_with_callers(&routes(), &table(ROUTES), &document(), async || {
            AccessTableCaller {
                subject: "account".to_owned(),
                owner_id: Uuid::nil(),
            }
        })
        .await
        .expect_err("no route refuses");
    assert_eq!(error.violations().len(), 9, "{error}");
}
