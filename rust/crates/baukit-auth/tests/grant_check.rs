use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{HeaderValue, Method, Request, StatusCode, header},
    middleware::from_fn_with_state,
    routing::get,
};
use baukit_auth::{
    Principal,
    access::{Access, AccessTable, Caller, enforce_access},
    ask_first::AskFirstChange,
    client_grant::{
        ClientGrantChange, ClientGrantService, ClientGrantStoreError, GrantCheck, GrantDenial,
        GrantOwner, GrantOwnerError, LimitChange, ManageUrl, check_client_grant,
    },
};
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_test::{
    InMemoryClientGrantStore, TraceCapture, assert_failure_logged_once, rejected_value_error,
};
use jiff::SignedDuration;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::credential_recheck::{NOTES_READ, NOTES_WRITE, TestError, assistant, client_id_of};

const ROW_VALUE: &str = "a private note";
const MANAGE: &str = "https://app.example/settings/agents";

struct Accounts(Result<Option<Uuid>, GrantOwnerError>);

impl GrantOwner for Accounts {
    async fn owner_of(&self, principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        assert_eq!(principal.subject(), "alice");
        self.0.clone()
    }
}

/// Accounts whose only account goes away after the first lookup.
#[derive(Default)]
struct ErasedAfterLookup(AtomicBool);

impl GrantOwner for ErasedAfterLookup {
    async fn owner_of(&self, _principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        let erased = self.0.swap(true, Ordering::SeqCst);
        Ok((!erased).then(Uuid::now_v7))
    }
}

struct World {
    store: Arc<InMemoryClientGrantStore>,
    owner_id: Uuid,
}

impl World {
    fn new() -> Self {
        Self {
            store: Arc::new(InMemoryClientGrantStore::new()),
            owner_id: Uuid::now_v7(),
        }
    }

    fn grants(&self) -> ClientGrantService<InMemoryClientGrantStore> {
        ClientGrantService::new(Arc::clone(&self.store), &[NOTES_READ]).expect("read permission")
    }

    fn check(
        &self,
        account: Result<Option<Uuid>, GrantOwnerError>,
    ) -> GrantCheck<InMemoryClientGrantStore, Accounts> {
        let manage_url = ManageUrl::new(MANAGE).expect("settings page");
        GrantCheck::new(self.grants(), Arc::new(Accounts(account)), manage_url)
    }

    async fn grant_id(&self) -> Result<Uuid, TestError> {
        Ok(client_id_of(
            &self.grants().caller(self.owner_id, &assistant()).await?,
        ))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        principal: Option<Principal>,
    ) -> Result<Answer, TestError> {
        send(self.check(Ok(Some(self.owner_id))), method, path, principal).await
    }
}

struct Answer {
    status: StatusCode,
    challenge: Option<HeaderValue>,
    body: Value,
}

fn table() -> AccessTable {
    let document = serde_json::from_value(json!({
        "openapi": "3.1.0",
        "info": {"title": "Notes", "version": "1"},
        "paths": {},
    }))
    .expect("document");
    AccessTable::new(
        &[
            (Method::GET, "/notes", Access::Granted(&[NOTES_READ])),
            (Method::PUT, "/notes", Access::Granted(&[NOTES_WRITE])),
            (Method::GET, "/tokens", Access::SessionOnly),
        ],
        &document,
    )
    .expect("table")
}

async fn send(
    check: GrantCheck<InMemoryClientGrantStore, Accounts>,
    method: Method,
    path: &str,
    principal: Option<Principal>,
) -> Result<Answer, TestError> {
    async fn credential(Extension(caller): Extension<Caller>) -> String {
        json!(caller.via()).to_string()
    }
    let app = Router::new()
        .route("/notes", get(credential).put(credential))
        .route("/tokens", get(credential))
        .route_layer(from_fn_with_state(table(), enforce_access))
        .route_layer(from_fn_with_state(check, check_client_grant));
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())?;
    if let Some(principal) = principal {
        request
            .extensions_mut()
            .insert(Caller::from_principal(&principal));
        request.extensions_mut().insert(principal);
    }
    let response = app.oneshot(request).await?;
    Ok(Answer {
        status: response.status(),
        challenge: response.headers().get(header::WWW_AUTHENTICATE).cloned(),
        body: serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?,
    })
}

fn assert_grant_required(answer: &Answer, missing: &[&str]) {
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(answer.challenge, None);
    let error = &answer.body["error"];
    assert_eq!(error["code"], "grant_required");
    assert_eq!(
        error["details"],
        json!({"missing": missing, "manageUrl": MANAGE})
    );
}

#[tokio::test]
async fn a_permission_that_only_the_token_has_needs_the_user() -> Result<(), TestError> {
    let world = World::new();
    let grant_id = world.grant_id().await?;
    let read = world.send(Method::GET, "/notes", Some(assistant())).await?;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.body, json!({"kind": "oauth_client", "id": grant_id}));

    let refused = world.send(Method::PUT, "/notes", Some(assistant())).await?;
    assert_grant_required(&refused, &["notes:write"]);

    let change = ClientGrantChange {
        label: None,
        permissions: [NOTES_READ, NOTES_WRITE]
            .map(|permission| permission.as_str().to_owned())
            .into(),
        expires_at: SystemClock.now() + SignedDuration::from_hours(1),
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
    };
    world
        .grants()
        .change(world.owner_id, grant_id, change)
        .await?;
    let allowed = world.send(Method::PUT, "/notes", Some(assistant())).await?;
    assert_eq!(allowed.status, StatusCode::OK);

    let narrow_token = assistant().with_scopes(["notes:read"]);
    let refused = world
        .send(Method::PUT, "/notes", Some(narrow_token))
        .await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "permission_denied");
    let refused = world
        .send(Method::GET, "/tokens", Some(assistant()))
        .await?;
    assert_eq!(refused.body["error"]["code"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn a_revoked_or_unnamed_client_never_falls_back_to_its_token() -> Result<(), TestError> {
    let world = World::new();
    let grant_id = world.grant_id().await?;
    world.grants().revoke(world.owner_id, grant_id).await?;
    let unnamed = Principal::new("alice").with_scopes(["notes:read"]);
    for principal in [assistant(), unnamed] {
        let refused = world.send(Method::GET, "/notes", Some(principal)).await?;
        assert_grant_required(&refused, &[]);
    }
    world.grants().reconnect(world.owner_id, grant_id).await?;
    let allowed = world.send(Method::GET, "/notes", Some(assistant())).await?;
    assert_eq!(allowed.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_failed_lookup_is_an_outage_and_an_unknown_account_ends_the_token()
-> Result<(), TestError> {
    let world = World::new();
    let failed = || GrantOwnerError::new("down");
    let dead_token = r#"Bearer error="invalid_token", error_description="invalid""#;
    for (account, status, code, challenge) in [
        (
            Ok(None),
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            Some(HeaderValue::from_static(dead_token)),
        ),
        (
            Err(failed()),
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            None,
        ),
    ] {
        let check = world.check(account);
        let refused = send(check, Method::GET, "/notes", Some(assistant())).await?;
        assert_eq!(refused.status, status);
        assert_eq!(refused.body["error"]["code"], code);
        assert_eq!(refused.challenge, challenge);
    }
    world.store.fail_with(ClientGrantStoreError::new("down"));
    let refused = world.send(Method::GET, "/notes", Some(assistant())).await?;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

#[tokio::test]
async fn a_client_with_an_account_is_never_told_that_its_token_is_dead() -> Result<(), TestError> {
    let world = World::new();
    let unlisted_app = Principal::new("alice")
        .with_client("https://id.example", "own-app")
        .with_scopes(["openid", "profile"]);
    for (method, path, code) in [
        (Method::GET, "/tokens", "permission_denied"),
        (Method::GET, "/notes", "grant_required"),
        (Method::PUT, "/notes", "grant_required"),
    ] {
        let refused = world.send(method, path, Some(unlisted_app.clone())).await?;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(refused.body["error"]["code"], code, "{path}");
        assert_eq!(refused.challenge, None, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn an_account_that_goes_away_during_the_grant_read_is_unknown() -> Result<(), TestError> {
    let world = World::new();
    world
        .store
        .fail_with(ClientGrantStoreError::new("the account was erased"));
    let accounts = Arc::new(ErasedAfterLookup::default());
    let check = GrantCheck::new(world.grants(), accounts, ManageUrl::new(MANAGE)?);
    let refused = check.caller(&assistant()).await;
    assert!(
        matches!(refused, Err(GrantDenial::UnknownAccount)),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_read_logs_its_cause_once_and_without_the_value() -> Result<(), TestError> {
    let world = World::new();
    let account = Err(GrantOwnerError::new(rejected_value_error(ROW_VALUE)));
    let capture = TraceCapture::install();
    send(
        world.check(account),
        Method::GET,
        "/notes",
        Some(assistant()),
    )
    .await?;
    assert_failure_logged_once(&capture, ROW_VALUE);
    drop(capture);

    let error = ClientGrantStoreError::new(rejected_value_error(ROW_VALUE));
    assert!(!format!("{error:?}").contains(ROW_VALUE));
    world.store.fail_with(error);
    let capture = TraceCapture::install();
    world.send(Method::GET, "/notes", Some(assistant())).await?;
    assert_failure_logged_once(&capture, ROW_VALUE);
    Ok(())
}

#[tokio::test]
async fn sessions_need_no_grant_and_strangers_stay_strangers() -> Result<(), TestError> {
    let world = World::new();
    world.store.fail_with(ClientGrantStoreError::new("down"));
    let check = world.check(Err(GrantOwnerError::new("down")));
    let session = Principal::new("alice").with_session();
    assert!(check.caller(&session).await?.is_session());
    let allowed = send(check, Method::GET, "/tokens", Some(session)).await?;
    assert_eq!(allowed.status, StatusCode::OK);
    let refused = world.send(Method::GET, "/notes", None).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn a_client_of_another_account_does_not_get_this_grant() -> Result<(), TestError> {
    let world = World::new();
    let grant_id = world.grant_id().await?;
    world.grants().revoke(world.owner_id, grant_id).await?;
    let other = world.check(Ok(Some(Uuid::now_v7())));
    assert_ne!(client_id_of(&other.caller(&assistant()).await?), grant_id);
    let own = world.check(Ok(Some(world.owner_id)));
    assert!(matches!(
        own.caller(&assistant()).await,
        Err(GrantDenial::GrantRequired(_))
    ));
    Ok(())
}

#[test]
fn the_settings_page_is_a_plain_web_address() {
    assert!(ManageUrl::new("http://localhost:5173/settings").is_ok());
    for refused in [
        "/settings/agents",
        "javascript:alert(1)",
        "https://user:word@app.example/",
        "https://",
    ] {
        assert!(ManageUrl::new(refused).is_err(), "{refused}");
    }
}
