use std::{collections::BTreeMap, error::Error, num::NonZeroU32, sync::Arc};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::FromRef,
    http::{HeaderMap, Method, Request, StatusCode, header},
    middleware::from_fn_with_state,
};
use baukit_audit::{
    ActivityAction, ActivityActor, ActivityLog, FeedOwner, NewActivity, Outcome, Via,
};
use baukit_auth::{
    AuthState, HasAuthState, IdentityVerifier, Principal, VerificationError,
    access::{Access, AccessTable, Route, enforce_access},
    client_grant::{GrantOwner, GrantOwnerError},
    establish_principal,
};
use baukit_data_subject::activity::{
    ActivityLabels, ActivityOpenApi, ActivityService, activity_routes,
};
use jiff::Timestamp;
use serde_json::Value;
use tower::ServiceExt as _;
use utoipa::OpenApi as _;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub const ROUTES: &[Route] = &[(Method::GET, "/me/activity", Access::SessionOnly)];
pub const PERIOD: &str = "/me/activity?from=2026-12-01T00:00:00Z&to=2026-12-31T00:00:00Z";
const MAX_BODY: usize = 1 << 20;

#[derive(Clone, Copy)]
pub enum Note {
    Updated,
    Deleted,
}

impl ActivityAction for Note {
    fn code(&self) -> &'static str {
        match self {
            Self::Updated => "note.updated",
            Self::Deleted => "note.deleted",
        }
    }

    fn target_kind(&self) -> Option<&'static str> {
        Some("note")
    }

    fn merges_repeats(&self) -> bool {
        false
    }
}

pub fn at(hour: i64) -> TestResult<Timestamp> {
    let start: Timestamp = "2026-12-20T00:00:00Z".parse()?;
    Ok(start.checked_add(jiff::SignedDuration::from_hours(hour))?)
}

pub fn activity(owner: Uuid, action: Note, via: Via, target: Option<Uuid>) -> NewActivity<Note> {
    NewActivity {
        owner: FeedOwner::Account(owner),
        actor: ActivityActor::Owner,
        via,
        action,
        target,
        count: NonZeroU32::MIN,
        outcome: Outcome::Succeeded,
        decision: None,
    }
}

/// Maps the bearer token to a principal, so a test chooses the kind of caller.
#[derive(Clone, Default)]
pub struct Principals(pub BTreeMap<&'static str, Principal>);

impl IdentityVerifier for Principals {
    async fn verify(&self, token: &str) -> Result<Principal, VerificationError> {
        Ok(self
            .0
            .get(token)
            .cloned()
            .unwrap_or_else(|| Principal::new(token).with_session()))
    }
}

pub struct Accounts(pub BTreeMap<&'static str, Uuid>);

impl GrantOwner for Accounts {
    async fn owner_of(&self, principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        Ok(self.0.get(principal.subject()).copied())
    }
}

struct AppState<L, N> {
    auth: AuthState<Principals>,
    activity: ActivityService<L, N, Accounts>,
}

impl<L: Clone, N: Clone> Clone for AppState<L, N> {
    fn clone(&self) -> Self {
        Self {
            auth: self.auth.clone(),
            activity: self.activity.clone(),
        }
    }
}

impl<L: ActivityLog, N: ActivityLabels> HasAuthState for AppState<L, N> {
    type Verifier = Principals;

    fn auth_state(&self) -> &AuthState<Principals> {
        &self.auth
    }
}

impl<L: Clone, N: Clone> FromRef<AppState<L, N>> for ActivityService<L, N, Accounts> {
    fn from_ref(state: &AppState<L, N>) -> Self {
        state.activity.clone()
    }
}

/// The route as a product mounts it, without the access table and the rate limiter.
pub fn routes<L, N>(log: L, labels: N, accounts: Accounts, principals: Principals) -> Router
where
    L: ActivityLog + Clone + 'static,
    N: ActivityLabels + Clone + 'static,
{
    let auth = AuthState::new(principals);
    let state = AppState {
        auth: auth.clone(),
        activity: ActivityService::new(log, labels, Arc::new(accounts)),
    };
    activity_routes::<AppState<L, N>, L, N, Accounts>()
        .with_state(state)
        .layer(from_fn_with_state(auth, establish_principal::<Principals>))
}

pub fn behind_access_table(routes: Router, principals: Principals) -> TestResult<Router> {
    let table = AccessTable::new(ROUTES, &ActivityOpenApi::openapi())?;
    Ok(routes
        .route_layer(from_fn_with_state(table, enforce_access))
        .layer(from_fn_with_state(
            AuthState::new(principals),
            establish_principal::<Principals>,
        )))
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub text: String,
    pub body: Value,
}

impl Answer {
    pub fn actions(&self) -> Vec<&str> {
        self.body["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["action"].as_str())
            .collect()
    }

    pub fn refused(&self) -> (u16, Option<&str>) {
        (self.status.as_u16(), self.body["error"]["code"].as_str())
    }
}

pub async fn get(app: &Router, path: &str, caller: Option<&str>) -> TestResult<Answer> {
    let mut request = Request::builder().uri(path);
    if let Some(caller) = caller {
        request = request.header(header::AUTHORIZATION, format!("Bearer {caller}"));
    }
    send(app, request.body(Body::empty())?).await
}

pub async fn post(app: &Router, path: &str, caller: &str, body: &Value) -> TestResult<Answer> {
    let request = Request::post(path)
        .header(header::AUTHORIZATION, format!("Bearer {caller}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    send(app, request).await
}

async fn send(app: &Router, request: Request<Body>) -> TestResult<Answer> {
    let response = app.clone().oneshot(request).await?;
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = to_bytes(response.into_body(), MAX_BODY).await?;
    Ok(Answer {
        status,
        headers,
        text: String::from_utf8(bytes.to_vec())?,
        body: serde_json::from_slice(&bytes)?,
    })
}
