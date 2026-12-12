use std::error::Error;

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    routing::{delete, get},
};
use baukit_test::{
    Access::{Allowed, Forbidden, NotFound, Unauthenticated},
    Caller, OperationFixtures, PermissionError, PermissionReport, PermissionTable, SecurityTarget,
    check_permission_table,
};
use serde_json::{Value, json};

const PERSONAL: &str = "personal";
const MEMBER: &str = "member";
const OWNER: &str = "owner";

/// Answers each listed token with its status and everyone else with 401.
fn guard(headers: &HeaderMap, answers: &[(&str, StatusCode)]) -> StatusCode {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    answers
        .iter()
        .find(|(name, _)| Some(*name) == token)
        .map_or(StatusCode::UNAUTHORIZED, |(_, status)| *status)
}

async fn read_note(headers: HeaderMap) -> StatusCode {
    let answers = [
        (PERSONAL, StatusCode::FORBIDDEN),
        (MEMBER, StatusCode::NOT_FOUND),
        (OWNER, StatusCode::OK),
    ];
    guard(&headers, &answers)
}

async fn write_note(headers: HeaderMap, Json(_): Json<Value>) -> StatusCode {
    read_note(headers).await
}

/// Accepts every token that names a user, also a personal one without grants.
async fn read_billing(headers: HeaderMap) -> StatusCode {
    let answers = [
        (PERSONAL, StatusCode::OK),
        (MEMBER, StatusCode::FORBIDDEN),
        (OWNER, StatusCode::OK),
    ];
    guard(&headers, &answers)
}

fn note_routes() -> Router {
    Router::new().route("/notes/{noteId}", get(read_note).put(write_note))
}

fn document() -> Value {
    json!({"paths": {"/notes/{noteId}": {"get": {}, "put": {}}}})
}

fn fixtures() -> OperationFixtures {
    OperationFixtures::new()
        .path_value("noteId", "note-1")
        .body("put", "/notes/{noteId}", json!({"title": "changed"}))
}

fn callers() -> [Caller; 4] {
    [
        Caller::anonymous(),
        Caller::bearer("personal token", PERSONAL),
        Caller::bearer("member", MEMBER),
        Caller::bearer("owner", OWNER),
    ]
}

fn table() -> PermissionTable<4> {
    let access = [Unauthenticated, Forbidden, NotFound, Allowed];
    PermissionTable::new(callers())
        .route("get", "/notes/{noteId}", access)
        .route("PUT", "/notes/{noteId}", access)
}

async fn check<const CALLERS: usize>(
    document: &Value,
    router: Router,
    fixtures: &OperationFixtures,
    table: &PermissionTable<CALLERS>,
) -> Result<PermissionReport, PermissionError> {
    check_permission_table(document, &SecurityTarget::router(router), fixtures, table).await
}

async fn violations<const CALLERS: usize>(
    document: &Value,
    router: Router,
    fixtures: &OperationFixtures,
    table: &PermissionTable<CALLERS>,
) -> Result<Vec<String>, Box<dyn Error>> {
    let error = check(document, router, fixtures, table)
        .await
        .err()
        .ok_or("the table must not match")?;
    Ok(error.violations().to_vec())
}

#[tokio::test]
async fn a_matching_table_reports_every_operation() -> Result<(), Box<dyn Error>> {
    let report = check(&document(), note_routes(), &fixtures(), &table()).await?;
    assert_eq!(
        report.probed,
        ["GET /notes/{noteId}", "PUT /notes/{noteId}"]
    );
    Ok(())
}

#[tokio::test]
async fn a_new_route_without_a_row_fails() -> Result<(), Box<dyn Error>> {
    let mut document = document();
    document["paths"]["/billing"] = json!({"get": {}});
    let router = note_routes().route("/billing", get(read_billing));
    assert_eq!(
        violations(&document, router, &fixtures(), &table()).await?,
        [
            "GET /billing: no row in the permission table; add one with .route(method, path, outcomes)"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_row_for_a_removed_route_fails() -> Result<(), Box<dyn Error>> {
    let table = table().route("get", "/gone", [Unauthenticated; 4]);
    assert_eq!(
        violations(&document(), note_routes(), &fixtures(), &table).await?,
        ["GET /gone: the table has a row for an operation that is not documented"]
    );
    Ok(())
}

#[tokio::test]
async fn a_second_entry_for_an_operation_fails() -> Result<(), Box<dyn Error>> {
    let table = table().exclude("get", "/notes/{noteId}", "also has a row");
    assert_eq!(
        violations(&document(), note_routes(), &fixtures(), &table).await?,
        ["GET /notes/{noteId}: 2 entries in the permission table, expected one"]
    );
    Ok(())
}

#[tokio::test]
async fn a_route_that_accepts_a_personal_token_without_grants_fails() -> Result<(), Box<dyn Error>>
{
    let document = json!({"paths": {"/billing": {"get": {}}}});
    let router = Router::new().route("/billing", get(read_billing));
    let table = PermissionTable::new(callers()).route(
        "get",
        "/billing",
        [Unauthenticated, Forbidden, Forbidden, Allowed],
    );
    assert_eq!(
        violations(&document, router, &fixtures(), &table).await?,
        ["GET /billing: personal token: expected 403, got status 200"]
    );
    Ok(())
}

#[tokio::test]
async fn a_change_that_locks_every_owner_out_fails() -> Result<(), Box<dyn Error>> {
    async fn locked(headers: HeaderMap) -> StatusCode {
        match read_note(headers).await {
            StatusCode::OK => StatusCode::FORBIDDEN,
            denied => denied,
        }
    }
    let router = Router::new().route("/notes/{noteId}", get(locked).put(locked));
    assert_eq!(
        violations(&document(), router, &fixtures(), &table()).await?,
        [
            "GET /notes/{noteId}: owner: expected allowed (2xx), got status 403",
            "PUT /notes/{noteId}: owner: expected allowed (2xx), got status 403",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_rejected_body_does_not_count_as_allowed() -> Result<(), Box<dyn Error>> {
    let without_body = OperationFixtures::new().path_value("noteId", "note-1");
    let table = PermissionTable::new([Caller::bearer("owner", OWNER)])
        .route("get", "/notes/{noteId}", [Allowed])
        .route("put", "/notes/{noteId}", [Allowed]);
    assert_eq!(
        violations(&document(), note_routes(), &without_body, &table).await?,
        ["PUT /notes/{noteId}: owner: expected allowed (2xx), got status 415"]
    );
    Ok(())
}

#[test]
fn a_caller_prints_its_name_and_not_its_token() {
    let printed = format!("{:?}", Caller::bearer("owner", "secret-token"));
    assert!(printed.contains("owner"), "{printed}");
    assert!(!printed.contains("secret-token"), "{printed}");
}

#[tokio::test]
async fn a_caller_header_goes_only_on_the_requests_of_that_caller() -> Result<(), Box<dyn Error>> {
    async fn remove(headers: HeaderMap) -> StatusCode {
        let key = headers.get("idempotency-key");
        if key.is_some() && key == headers.get("x-expected-key") {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::FORBIDDEN
        }
    }
    let document = json!({"paths": {"/me": {"delete": {}}}});
    let target = SecurityTarget::router(Router::new().route("/me", delete(remove)));
    let fixtures = OperationFixtures::new().header("x-expected-key", "owner-key");
    let table = PermissionTable::new([
        Caller::bearer("member", MEMBER).header("idempotency-key", "member-key"),
        Caller::bearer("owner", OWNER).header("idempotency-key", "owner-key"),
    ])
    .route("delete", "/me", [Forbidden, Allowed]);

    check_permission_table(&document, &target, &fixtures, &table).await?;
    Ok(())
}
