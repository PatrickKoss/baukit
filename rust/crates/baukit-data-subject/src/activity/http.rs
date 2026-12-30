use std::time::Duration;

use axum::{
    Extension, Json, Router,
    extract::{FromRef, State},
    http::{HeaderName, header},
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_audit::{
    ActivityDecision, ActivityEntry, ActivityError, ActivityFilter, ActivityLog, Code,
    MAX_ACTIVITY_ACTIONS, MAX_CODE_LEN, Outcome, RecordedActor, Via, ViaFilter,
};
use baukit_auth::{
    AuthRejection, HasAuthState, Principal, access::Caller, client_grant::GrantOwner,
};
use baukit_core::pagination::PageParams;
use baukit_http::{ApiError, ApiQuery, ErrorEnvelope};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::{
    IntoParams, ToSchema,
    openapi::schema::{Array, ArrayBuilder, Object, ObjectBuilder, Type},
};
use uuid::Uuid;

use super::{
    ActivityLabels, ActivityService, LabelSet,
    labels::CredentialLabel,
    service::{NamedPage, ReadError},
};

pub(super) const STORE_RETRY_AFTER: Duration = Duration::from_secs(5);
const VIA_SESSION: &str = "session";
pub(super) const NO_STORE: [(HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
struct ActivityQuery {
    /// Start of the period, included. Keep it while you follow `nextCursor`.
    #[param(value_type = String, format = DateTime)]
    from: Timestamp,
    /// End of the period, excluded, at most 92 days after `from`.
    #[param(value_type = String, format = DateTime)]
    to: Timestamp,
    #[serde(default)]
    #[param(schema_with = actions_schema, required = false)]
    action: Vec<String>,
    /// Only what the caller did in the own session, without a token or an agent. Not with `viaId`.
    #[param(schema_with = via_schema, required = false)]
    via: Option<String>,
    /// Only actions made with this API token or client grant. Not with `via`.
    via_id: Option<Uuid>,
    /// Only actions on this object.
    target_id: Option<Uuid>,
    /// Page size.
    #[param(minimum = 1, maximum = 200, default = 50)]
    limit: Option<i64>,
    /// `nextCursor` of the page before, with the same period and filters.
    cursor: Option<String>,
}

fn actions_schema() -> Array {
    let code = ObjectBuilder::new()
        .schema_type(Type::String)
        .max_length(Some(MAX_CODE_LEN))
        .pattern(Some("^[a-z0-9._:-]+$"));
    ArrayBuilder::new()
        .description(Some(
            "Only these action codes. Repeat the parameter for more than one.",
        ))
        .items(code)
        .max_items(Some(MAX_ACTIVITY_ACTIONS))
        .build()
}

fn via_schema() -> Object {
    ObjectBuilder::new()
        .schema_type(Type::String)
        .enum_values(Some([VIA_SESSION]))
        .build()
}

impl ActivityQuery {
    fn via_filter(&self) -> Result<Option<ViaFilter>, ApiError> {
        match (self.via.as_deref(), self.via_id) {
            (None, None) => Ok(None),
            (None, Some(id)) => Ok(Some(ViaFilter::Credential(id))),
            (Some(VIA_SESSION), None) => Ok(Some(ViaFilter::OwnSession)),
            (Some(VIA_SESSION), Some(_)) => Err(ApiError::validation_field(
                "via",
                "cannot be combined with viaId",
            )),
            (Some(_), _) => Err(ApiError::validation_field("via", "must be session")),
        }
    }

    fn checked(self) -> Result<(ActivityFilter, PageParams), ApiError> {
        let mut filter = ActivityFilter::new(self.from, self.to)
            .map_err(|error| ApiError::validation_field("from", error.to_string()))?;
        let actions = self
            .action
            .iter()
            .map(|action| Code::new(action))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ApiError::validation_field("action", "is not an action code"))?;
        filter = filter
            .with_actions(actions)
            .map_err(|error| ApiError::validation_field("action", error.to_string()))?;
        if let Some(via) = self.via_filter()? {
            filter = filter.with_via(via);
        }
        if let Some(id) = self.target_id {
            filter = filter.with_target_id(id);
        }
        Ok((filter, PageParams::new(self.limit, self.cursor)?))
    }
}

/// One page of the feed, newest first.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActivityPageDto {
    items: Vec<ActivityEntryDto>,
    /// The `cursor` of the next page, null on the last one.
    #[schema(required)]
    next_cursor: Option<String>,
}

impl From<NamedPage> for ActivityPageDto {
    fn from(NamedPage { page, labels }: NamedPage) -> Self {
        let page = page.map(|entry| ActivityEntryDto::new(entry, &labels));
        Self {
            items: page.items,
            next_cursor: page.next_cursor,
        }
    }
}

/// One thing that happened in the account.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ActivityEntryDto {
    id: Uuid,
    /// RFC 3339 in UTC.
    #[schema(format = DateTime)]
    occurred_at: String,
    /// The code of the action, such as `note.deleted`.
    action: String,
    outcome: ActivityOutcomeDto,
    actor: ActivityActorDto,
    /// The credential, only when the caller acted.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    via: Option<ActivityViaDto>,
    /// What the action changed. Missing when the action has no target.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    target: Option<ActivityTargetDto>,
    /// How many objects or repeats the entry counts.
    #[schema(minimum = 1)]
    count: u64,
    /// What the caller answered when the agent had to ask first. Missing when it did not ask.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    decision: Option<ActivityDecisionDto>,
}

impl ActivityEntryDto {
    fn new(entry: ActivityEntry, labels: &LabelSet) -> Self {
        let own = entry.actor == RecordedActor::Owner;
        Self {
            id: entry.id,
            occurred_at: entry.occurred_at.to_string(),
            action: entry.action.into(),
            outcome: entry.outcome.into(),
            actor: ActivityActorDto::new(entry.actor, labels),
            via: own.then(|| ActivityViaDto::new(entry.via, labels)),
            target: entry
                .target_kind
                .map(|kind| ActivityTargetDto::new(kind, entry.target_id, labels)),
            count: entry.count.get(),
            decision: own.then_some(entry.decision).flatten().map(Into::into),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ActivityAnswerDto {
    /// Approved by the caller.
    Approved,
    /// Rejected by the caller, so the action did not run.
    Rejected,
}

/// The answer of the caller to an agent that had to ask first, given in the caller's own session.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ActivityDecisionDto {
    answer: ActivityAnswerDto,
    /// The id of the action that waited for the answer.
    pending_action_id: Uuid,
}

impl From<ActivityDecision> for ActivityDecisionDto {
    fn from(decision: ActivityDecision) -> Self {
        let (answer, pending_action_id) = match decision {
            ActivityDecision::Approved(id) => (ActivityAnswerDto::Approved, id),
            ActivityDecision::Rejected(id) => (ActivityAnswerDto::Rejected, id),
        };
        Self {
            answer,
            pending_action_id,
        }
    }
}

/// Whether the action happened or was refused.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ActivityOutcomeDto {
    Succeeded,
    Denied,
}

impl From<Outcome> for ActivityOutcomeDto {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Succeeded => Self::Succeeded,
            Outcome::Denied => Self::Denied,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ActivityActorKindDto {
    /// The caller.
    #[serde(rename = "self")]
    Caller,
    Member,
    /// A member whose account is erased.
    FormerMember,
    /// Support staff. The API never says which person.
    Support,
    /// The service itself.
    System,
}

/// Who acted.
#[derive(Debug, Serialize, ToSchema)]
struct ActivityActorDto {
    kind: ActivityActorKindDto,
    /// The name of a member.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    label: Option<String>,
}

impl ActivityActorDto {
    fn new(actor: RecordedActor, labels: &LabelSet) -> Self {
        let (kind, label) = match actor {
            RecordedActor::Owner => (ActivityActorKindDto::Caller, None),
            RecordedActor::Member(id) => (
                ActivityActorKindDto::Member,
                labels.member(id).map(str::to_owned),
            ),
            RecordedActor::FormerMember => (ActivityActorKindDto::FormerMember, None),
            RecordedActor::Support => (ActivityActorKindDto::Support, None),
            RecordedActor::System => (ActivityActorKindDto::System, None),
        };
        Self { kind, label }
    }
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ActivityViaKindDto {
    Session,
    ApiToken,
    /// An agent that the caller connected.
    OauthClient,
    System,
}

/// The credential of an action.
#[derive(Debug, Serialize, ToSchema)]
struct ActivityViaDto {
    kind: ActivityViaKindDto,
    /// The id of the API token or client grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    id: Option<Uuid>,
    /// Its name now. Missing after its deletion.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    label: Option<String>,
    /// False after its revocation or expiry. Missing after its deletion.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    active: Option<bool>,
}

impl ActivityViaDto {
    fn new(via: Via, labels: &LabelSet) -> Self {
        match via {
            Via::Session => Self::unnamed(ActivityViaKindDto::Session),
            Via::System => Self::unnamed(ActivityViaKindDto::System),
            Via::ApiToken(id) => {
                Self::credential(ActivityViaKindDto::ApiToken, id, labels.api_token(id))
            }
            Via::OauthClient(id) => {
                Self::credential(ActivityViaKindDto::OauthClient, id, labels.oauth_client(id))
            }
        }
    }

    const fn unnamed(kind: ActivityViaKindDto) -> Self {
        Self {
            kind,
            id: None,
            label: None,
            active: None,
        }
    }

    fn credential(kind: ActivityViaKindDto, id: Uuid, label: Option<&CredentialLabel>) -> Self {
        Self {
            kind,
            id: Some(id),
            label: label.map(|label| label.name.clone()),
            active: label.map(|label| label.active),
        }
    }
}

/// What an action changed.
#[derive(Debug, Serialize, ToSchema)]
struct ActivityTargetDto {
    /// The kind of object, such as `note`.
    kind: String,
    /// Missing for a batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    id: Option<Uuid>,
    /// Its name now. Missing after its deletion.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    label: Option<String>,
}

impl ActivityTargetDto {
    fn new(kind: Code, id: Option<Uuid>, labels: &LabelSet) -> Self {
        let label = id
            .and_then(|id| labels.target(kind.as_str(), id))
            .map(str::to_owned);
        Self {
            kind: kind.into(),
            id,
            label,
        }
    }
}

/// The activity route for an OpenAPI document. Merge it before applying error response rules.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(list_activity),
    components(schemas(
        ActivityPageDto,
        ActivityEntryDto,
        ActivityOutcomeDto,
        ActivityDecisionDto,
        ActivityAnswerDto,
        ActivityActorDto,
        ActivityActorKindDto,
        ActivityViaDto,
        ActivityViaKindDto,
        ActivityTargetDto
    )),
    tags((name = "activity", description = "What happened in the caller's account"))
)]
pub struct ActivityOpenApi;

/// `GET /me/activity`: the caller reads the activity feed of the own account, newest first.
///
/// Mount it inside the product's authentication and rate-limit layers. Only the user's own session
/// may read it, because the feed is a profile of behaviour. The handler refuses every other caller,
/// and the access table of the product says the same with
/// `(Method::GET, "/me/activity", Access::SessionOnly)`. Do not offer it as an MCP tool.
pub fn activity_routes<St, L, N, O>() -> Router<St>
where
    St: HasAuthState + Clone + Send + Sync + 'static,
    L: ActivityLog + Clone + 'static,
    N: ActivityLabels + Clone + 'static,
    O: GrantOwner,
    ActivityService<L, N, O>: FromRef<St>,
{
    Router::new().route("/me/activity", get(list_activity::<L, N, O>))
}

pub(super) fn is_own_session(principal: &Principal, caller: Option<Extension<Caller>>) -> bool {
    caller.map_or_else(
        || Caller::from_principal(principal).is_session(),
        |Extension(caller)| caller.is_session(),
    )
}

fn refusal(error: ReadError) -> Response {
    match error {
        ReadError::UnknownAccount => AuthRejection::PermissionDenied.into_response(),
        ReadError::Activity(ActivityError::Page(error)) => ApiError::from(error).into_response(),
        ReadError::Activity(ActivityError::InvalidInput(problem)) => {
            ApiError::validation_field("query", problem).into_response()
        }
        ReadError::Account(_)
        | ReadError::Activity(ActivityError::Corrupt(_) | ActivityError::Store(_)) => {
            ApiError::unavailable(STORE_RETRY_AFTER)
                .with_cause(error)
                .into_response()
        }
    }
}

#[utoipa::path(
    get, path = "/me/activity", security(("bearerAuth" = [])), tag = "activity",
    params(ActivityQuery),
    responses(
        (status = 200, description = "One page of the caller's activity, newest first", body = ActivityPageDto),
        (status = 400, description = "validation_failed", body = ErrorEnvelope),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 403, description = "permission_denied: not the user's own session", body = ErrorEnvelope),
        (status = 503, description = "unavailable", body = ErrorEnvelope)
    )
)]
async fn list_activity<L, N, O>(
    State(service): State<ActivityService<L, N, O>>,
    principal: Principal,
    caller: Option<Extension<Caller>>,
    query: Result<ApiQuery<ActivityQuery>, ApiError>,
) -> Response
where
    L: ActivityLog,
    N: ActivityLabels,
    O: GrantOwner,
{
    if !is_own_session(&principal, caller) {
        return AuthRejection::PermissionDenied.into_response();
    }
    let checked = query.and_then(|ApiQuery(query)| query.checked());
    let (filter, page) = match checked {
        Ok(checked) => checked,
        Err(error) => return error.into_response(),
    };
    match service.read(&principal, &filter, &page).await {
        Ok(page) => (NO_STORE, Json(ActivityPageDto::from(page))).into_response(),
        Err(error) => refusal(error),
    }
}
