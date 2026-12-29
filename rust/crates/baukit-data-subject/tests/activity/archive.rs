//! The routes for archived activity over in-memory requests.
use std::{collections::BTreeMap, num::NonZeroU64, sync::Arc};

use axum::{
    Router,
    extract::FromRef,
    http::{Method, header},
    middleware::from_fn_with_state,
};
use baukit_audit::{
    ActivityEntry, ActivityError, ActivityPeriod, ActivityRequest, ActivityRequestError,
    ActivityRequester, ActivityRequests, ActivityResultPage, Code, MemoryActivityRequests, Outcome,
    RecordedActor, Via,
};
use baukit_auth::{
    AuthState, HasAuthState, Principal,
    access::{Access, AccessTable, Route},
    establish_principal,
};
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_data_subject::activity::{
    ActivityArchiveOpenApi, ActivityArchiveService, ActivityLabels, LabelSet, WantedLabels,
    activity_archive_routes,
};
use baukit_test::rejected_value_error;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use utoipa::OpenApi as _;
use uuid::Uuid;

use super::support::{Accounts, Answer, Principals, TestResult, get, post};

const ALICE: Uuid = Uuid::from_u128(1);
const BOB: Uuid = Uuid::from_u128(2);
const CAROL: Uuid = Uuid::from_u128(3);
const NOTE: Uuid = Uuid::from_u128(30);
const REQUESTS: &str = "/me/activity/archive-requests";
const ARCHIVE_ROUTES: &[Route] = &[
    (Method::POST, REQUESTS, Access::SessionOnly),
    (Method::GET, REQUESTS, Access::SessionOnly),
    (
        Method::GET,
        "/me/activity/archive-requests/{id}/result",
        Access::SessionOnly,
    ),
];

#[derive(Clone)]
struct NoteTitle;

impl ActivityLabels for NoteTitle {
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let mut labels = LabelSet::default();
        for id in wanted.targets("note").filter(|_| owner == ALICE) {
            labels.name_target("note", id, "Shopping");
        }
        Ok(labels)
    }
}

/// A store that is down, so an answer other than 503 proves that no query ran.
struct Down;

fn down<T>() -> Result<T, ActivityError> {
    Err(rejected_value_error("a private note").into())
}

impl ActivityRequests for Down {
    async fn ask(
        &self,
        _: ActivityRequester<'_>,
        _: ActivityPeriod,
    ) -> Result<ActivityRequest, ActivityRequestError> {
        Ok(down()?)
    }

    async fn list(&self, _: Uuid) -> Result<Vec<ActivityRequest>, ActivityError> {
        down()
    }

    async fn read(
        &self,
        _: Uuid,
        _: Uuid,
        _: u32,
    ) -> Result<Option<ActivityResultPage>, ActivityError> {
        down()
    }
}

struct AppState<R> {
    auth: AuthState<Principals>,
    archive: ActivityArchiveService<R, NoteTitle, Accounts>,
}

impl<R> Clone for AppState<R> {
    fn clone(&self) -> Self {
        Self {
            auth: self.auth.clone(),
            archive: self.archive.clone(),
        }
    }
}

impl<R: ActivityRequests> HasAuthState for AppState<R> {
    type Verifier = Principals;

    fn auth_state(&self) -> &AuthState<Principals> {
        &self.auth
    }
}

impl<R> FromRef<AppState<R>> for ActivityArchiveService<R, NoteTitle, Accounts> {
    fn from_ref(state: &AppState<R>) -> Self {
        state.archive.clone()
    }
}

fn signed_in(subject: &str, minutes_ago: i64) -> Principal {
    Principal::new(subject)
        .with_session()
        .with_authenticated_at(SystemClock.now() - SignedDuration::from_mins(minutes_ago))
}

fn app<R: ActivityRequests + 'static>(requests: R) -> Router {
    let principals = Principals(BTreeMap::from([
        ("alice", signed_in("alice", 1)),
        ("bob", signed_in("bob", 1)),
        ("carol", signed_in("carol", 1)),
        ("stranger", signed_in("stranger", 1)),
        ("alice-later", signed_in("alice", 16)),
        ("alice-undated", Principal::new("alice").with_session()),
        (
            "agent",
            Principal::new("alice")
                .with_scopes(["activity:read"])
                .with_authenticated_at(SystemClock.now()),
        ),
    ]));
    let accounts = Accounts(BTreeMap::from([
        ("alice", ALICE),
        ("bob", BOB),
        ("carol", CAROL),
    ]));
    let auth = AuthState::new(principals);
    let state = AppState {
        auth: auth.clone(),
        archive: ActivityArchiveService::new(requests, NoteTitle, Arc::new(accounts)),
    };
    activity_archive_routes::<AppState<R>, R, NoteTitle, Accounts>()
        .with_state(state)
        .layer(from_fn_with_state(auth, establish_principal::<Principals>))
}

/// Alice and Bob have a feed, Carol has none.
fn world() -> (Router, MemoryActivityRequests) {
    let requests = MemoryActivityRequests::default();
    requests.add_feed(ALICE);
    requests.add_feed(BOB);
    (app(requests.clone()), requests)
}

fn period() -> Value {
    json!({"from": "2026-01-01T00:00:00Z", "to": "2026-06-01T00:00:00Z"})
}

fn entries(count: u128) -> TestResult<Vec<ActivityEntry>> {
    let occurred_at: Timestamp = "2026-03-01T00:00:00Z".parse()?;
    let (updated, note) = (Code::new("note.updated")?, Code::new("note")?);
    Ok((1..=count)
        .map(|id| ActivityEntry {
            id: Uuid::from_u128(id),
            occurred_at,
            action: updated.clone(),
            outcome: Outcome::Succeeded,
            actor: RecordedActor::Owner,
            via: Via::Session,
            target_kind: Some(note.clone()),
            target_id: Some(NOTE),
            count: NonZeroU64::MIN,
            decision: None,
        })
        .collect())
}

fn id_of(answer: &Answer) -> TestResult<Uuid> {
    Ok(answer.body["id"].as_str().ok_or("no id")?.parse()?)
}

fn result_of(request: Uuid) -> String {
    format!("{REQUESTS}/{request}/result")
}

fn not_stored(answer: &Answer) -> bool {
    answer
        .headers
        .get(header::CACHE_CONTROL)
        .is_some_and(|value| value == "no-store")
}

#[tokio::test]
async fn a_user_asks_waits_and_reads_every_page() -> TestResult {
    let (app, requests) = world();
    let asked = post(&app, REQUESTS, "alice", &period()).await?;
    assert_eq!(asked.status, 202);
    assert_eq!(asked.body["state"], "queued");
    assert_eq!(asked.body["from"], "2026-01-01T00:00:00Z");
    assert_eq!(asked.body.get("expiresAt"), None);
    assert!(not_stored(&asked));
    let id = id_of(&asked)?;
    let early = get(&app, &result_of(id), Some("alice")).await?;
    assert_eq!(early.refused(), (404, Some("not_found")));

    requests.finish(id, entries(201)?);
    let listed = get(&app, REQUESTS, Some("alice-later")).await?;
    assert_eq!(listed.body["items"][0]["id"], json!(id));
    assert_eq!(listed.body["items"][0]["state"], "ready");
    assert!(listed.body["items"][0]["expiresAt"].is_string());
    assert!(not_stored(&listed));

    let first = get(&app, &result_of(id), Some("alice-later")).await?;
    assert_eq!(first.actions().len(), 200);
    assert_eq!(first.body["items"][0]["target"]["label"], "Shopping");
    assert!(not_stored(&first));
    let cursor = first.body["nextCursor"].as_str().ok_or("no cursor")?;
    let next = format!("{}?cursor={cursor}", result_of(id));
    let second = get(&app, &next, Some("alice")).await?;
    assert_eq!(second.actions().len(), 1);
    assert_eq!(second.body["nextCursor"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_second_account_neither_sees_nor_reads_the_request() -> TestResult {
    let (app, requests) = world();
    let id = id_of(&post(&app, REQUESTS, "alice", &period()).await?)?;
    requests.finish(id, entries(1)?);
    let other = get(&app, &result_of(id), Some("bob")).await?;
    let unknown = get(&app, &result_of(Uuid::from_u128(99)), Some("bob")).await?;
    assert_eq!(other.refused(), (404, Some("not_found")));
    assert_eq!(other.refused(), unknown.refused());
    let listed = get(&app, REQUESTS, Some("bob")).await?;
    assert_eq!(listed.body, json!({"items": []}));
    Ok(())
}

#[tokio::test]
async fn one_request_is_open_and_three_in_30_days_are_the_limit() -> TestResult {
    let (app, requests) = world();
    for _ in 0..3 {
        let id = id_of(&post(&app, REQUESTS, "alice", &period()).await?)?;
        let twice = post(&app, REQUESTS, "alice", &period()).await?;
        assert_eq!(twice.refused(), (409, Some("activity_request_open")));
        requests.finish(id, Vec::new());
    }
    let fourth = post(&app, REQUESTS, "alice", &period()).await?;
    assert_eq!(fourth.refused(), (429, Some("activity_request_limit")));
    let wait: u64 = fourth.headers[header::RETRY_AFTER].to_str()?.parse()?;
    let days = 24 * 60 * 60;
    assert!((29 * days..=30 * days).contains(&wait), "{wait}");
    assert_eq!(post(&app, REQUESTS, "bob", &period()).await?.status, 202);
    Ok(())
}

#[tokio::test]
async fn an_account_without_a_feed_can_ask_for_nothing() -> TestResult {
    let (app, _) = world();
    let asked = post(&app, REQUESTS, "carol", &period()).await?;
    assert_eq!(asked.refused(), (404, Some("not_found")));
    let listed = get(&app, REQUESTS, Some("carol")).await?;
    assert_eq!(listed.body, json!({"items": []}));
    Ok(())
}

#[tokio::test]
async fn a_request_needs_a_sign_in_of_the_last_15_minutes() -> TestResult {
    let (app, _) = world();
    for caller in ["alice-later", "alice-undated"] {
        let asked = post(&app, REQUESTS, caller, &period()).await?;
        assert_eq!(asked.refused(), (403, Some("recent_sign_in_required")));
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_caller_and_a_bad_request_reach_no_store() -> TestResult {
    let app = app(Down);
    let result = result_of(NOTE);
    for caller in ["agent", "stranger"] {
        let denied = (403, Some("permission_denied"));
        assert_eq!(
            post(&app, REQUESTS, caller, &period()).await?.refused(),
            denied
        );
        for path in [REQUESTS, &result] {
            assert_eq!(get(&app, path, Some(caller)).await?.refused(), denied);
        }
    }
    for path in [REQUESTS, &result] {
        assert_eq!(get(&app, path, None).await?.status, 401);
    }
    for (body, status) in [
        (
            json!({"from": "2026-06-01T00:00:00Z", "to": "2026-01-01T00:00:00Z"}),
            400,
        ),
        (
            json!({"from": "2024-01-01T00:00:00Z", "to": "2026-01-01T00:00:00Z"}),
            400,
        ),
        (json!({"from": "2026-01-01T00:00:00Z"}), 422),
        (
            json!({"from": "2026-01-01T00:00:00Z", "to": "2026-06-01T00:00:00Z", "account": BOB}),
            422,
        ),
    ] {
        assert_eq!(post(&app, REQUESTS, "alice", &body).await?.status, status);
    }
    for path in [
        format!("{result}?cursor=-1"),
        format!("{result}?cursor=next"),
        format!("{result}?page=1"),
        format!("{REQUESTS}/not-an-id/result"),
    ] {
        assert_eq!(get(&app, &path, Some("alice")).await?.status, 400, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn a_store_that_is_down_answers_503_without_its_error() -> TestResult {
    let app = app(Down);
    for answer in [
        post(&app, REQUESTS, "alice", &period()).await?,
        get(&app, REQUESTS, Some("alice")).await?,
        get(&app, &result_of(NOTE), Some("alice")).await?,
    ] {
        assert_eq!(answer.status, 503);
        assert!(answer.headers.contains_key(header::RETRY_AFTER));
        assert!(!answer.text.contains("a private note"));
    }
    Ok(())
}

#[test]
fn the_document_has_every_route() -> TestResult {
    AccessTable::new(ARCHIVE_ROUTES, &ActivityArchiveOpenApi::openapi())?;
    Ok(())
}
