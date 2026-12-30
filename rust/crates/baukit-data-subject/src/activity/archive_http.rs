use axum::{
    Extension, Json, Router,
    extract::{FromRef, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_audit::{
    ActivityError, ActivityPeriod, ActivityRequest, ActivityRequestError, ActivityRequestState,
    ActivityRequests,
};
use baukit_auth::{
    AuthRejection, HasAuthState, Principal, access::Caller, client_grant::GrantOwner,
};
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_http::{ApiError, ApiJson, ApiPath, ApiQuery, ErrorEnvelope};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::{
    ActivityArchiveService, ActivityLabels,
    archive_service::ArchiveError,
    http::{self, ActivityPageDto, NO_STORE, STORE_RETRY_AFTER, is_own_session},
};

/// How old a sign-in may be when it asks for the archive.
const RECENT_SIGN_IN: SignedDuration = SignedDuration::from_mins(15);

/// The period whose activity the caller wants.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActivityArchiveRequestBody {
    /// Start of the period, included.
    #[schema(value_type = String, format = DateTime)]
    from: Timestamp,
    /// End of the period, excluded, at most 400 days after `from`.
    #[schema(value_type = String, format = DateTime)]
    to: Timestamp,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum ActivityArchiveStateDto {
    /// The service still collects the entries.
    Queued,
    /// The result opens until `expiresAt`.
    Ready,
    /// There is no result. The caller may ask again, and this one counts against no limit.
    Failed,
    /// The result is deleted.
    Expired,
}

/// One request for archived activity.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ActivityArchiveRequestDto {
    id: Uuid,
    /// RFC 3339 in UTC.
    #[schema(format = DateTime)]
    from: String,
    /// RFC 3339 in UTC.
    #[schema(format = DateTime)]
    to: String,
    /// RFC 3339 in UTC.
    #[schema(format = DateTime)]
    created_at: String,
    state: ActivityArchiveStateDto,
    /// RFC 3339 in UTC. Only when `state` is `ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, format = DateTime)]
    expires_at: Option<String>,
}

impl From<ActivityRequest> for ActivityArchiveRequestDto {
    fn from(request: ActivityRequest) -> Self {
        let (state, expires_at) = match request.state {
            ActivityRequestState::Queued => (ActivityArchiveStateDto::Queued, None),
            ActivityRequestState::Ready { expires_at } => {
                (ActivityArchiveStateDto::Ready, Some(expires_at.to_string()))
            }
            ActivityRequestState::Failed => (ActivityArchiveStateDto::Failed, None),
            ActivityRequestState::Expired => (ActivityArchiveStateDto::Expired, None),
        };
        Self {
            id: request.id,
            from: request.period.from().to_string(),
            to: request.period.to().to_string(),
            created_at: request.created_at.to_string(),
            state,
            expires_at,
        }
    }
}

/// The requests of the last 30 days, newest first.
#[derive(Debug, Serialize, ToSchema)]
struct ActivityArchiveRequestsDto {
    items: Vec<ActivityArchiveRequestDto>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ResultQuery {
    /// `nextCursor` of the page before.
    #[param(pattern = "^[0-9]{1,9}$")]
    cursor: Option<String>,
}

impl ResultQuery {
    fn number(self) -> Result<u32, ApiError> {
        self.cursor.map_or(Ok(0), |cursor| {
            cursor
                .parse()
                .map_err(|_| ApiError::validation_field("cursor", "is not a cursor of this result"))
        })
    }
}

/// The routes for archived activity, for an OpenAPI document. Merge it beside
/// [`ActivityOpenApi`](super::ActivityOpenApi) and before applying error response rules.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        ask_for_archived_activity,
        list_archived_activity_requests,
        read_archived_activity
    ),
    components(schemas(
        ActivityArchiveRequestBody,
        ActivityArchiveRequestDto,
        ActivityArchiveRequestsDto,
        ActivityArchiveStateDto
    ))
)]
pub struct ActivityArchiveOpenApi;

/// The caller asks for the archived activity of the own account, sees how far the requests are and reads the
/// results.
///
/// Mount them only when the product archives the activity feeds, inside its authentication and rate-limit layers.
/// Only the user's own session may use them, and a request needs a sign-in within the last 15 minutes. The access
/// table of the product has `Access::SessionOnly` for each:
///
/// - `POST /me/activity/archive-requests`
/// - `GET /me/activity/archive-requests`
/// - `GET /me/activity/archive-requests/{id}/result`
///
/// Do not offer them as MCP tools.
pub fn activity_archive_routes<St, R, N, O>() -> Router<St>
where
    St: HasAuthState + Clone + Send + Sync + 'static,
    R: ActivityRequests + 'static,
    N: ActivityLabels + Clone + 'static,
    O: GrantOwner,
    ActivityArchiveService<R, N, O>: FromRef<St>,
{
    Router::new()
        .route(
            "/me/activity/archive-requests",
            get(list_archived_activity_requests::<R, N, O>)
                .post(ask_for_archived_activity::<R, N, O>),
        )
        .route(
            "/me/activity/archive-requests/{id}/result",
            get(read_archived_activity::<R, N, O>),
        )
}

fn refusal(error: ArchiveError) -> Response {
    match error {
        ArchiveError::UnknownAccount => AuthRejection::PermissionDenied.into_response(),
        ArchiveError::Request(ActivityRequestError::NoFeed) => {
            ApiError::not_found("the account has no activity").into_response()
        }
        ArchiveError::Request(ActivityRequestError::Open) => ApiError::new(
            StatusCode::CONFLICT,
            "activity_request_open",
            "another request is not finished",
        )
        .into_response(),
        ArchiveError::Request(ActivityRequestError::Limit { retry_after }) => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "activity_request_limit",
            "three requests in 30 days are the limit",
        )
        .with_retry_after(retry_after.as_secs().saturating_add(1))
        .into_response(),
        ArchiveError::Request(ActivityRequestError::Activity(ActivityError::InvalidInput(
            problem,
        ))) => ApiError::validation_field("from", problem).into_response(),
        ArchiveError::Account(_) | ArchiveError::Request(ActivityRequestError::Activity(_)) => {
            ApiError::unavailable(STORE_RETRY_AFTER)
                .with_cause(error)
                .into_response()
        }
    }
}

fn signed_in_recently(principal: &Principal) -> bool {
    principal
        .authenticated_at()
        .is_some_and(|at| at.duration_until(SystemClock.now()) <= RECENT_SIGN_IN)
}

#[utoipa::path(
    post, path = "/me/activity/archive-requests", security(("bearerAuth" = [])), tag = "activity",
    request_body = ActivityArchiveRequestBody,
    responses(
        (status = 202, description = "The service collects the entries", body = ActivityArchiveRequestDto),
        (status = 400, description = "validation_failed", body = ErrorEnvelope),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 403, description = "permission_denied: not the user's own session. recent_sign_in_required: the sign-in is older than 15 minutes", body = ErrorEnvelope),
        (status = 404, description = "not_found: the account has no activity", body = ErrorEnvelope),
        (status = 409, description = "activity_request_open: another request is not finished", body = ErrorEnvelope),
        (status = 422, description = "The body lacks a field or has an unknown one", body = ErrorEnvelope),
        (status = 429, description = "activity_request_limit: three requests in 30 days", body = ErrorEnvelope),
        (status = 503, description = "unavailable", body = ErrorEnvelope)
    )
)]
async fn ask_for_archived_activity<R, N, O>(
    State(service): State<ActivityArchiveService<R, N, O>>,
    principal: Principal,
    caller: Option<Extension<Caller>>,
    body: Result<ApiJson<ActivityArchiveRequestBody>, ApiError>,
) -> Response
where
    R: ActivityRequests,
    N: ActivityLabels,
    O: GrantOwner,
{
    if !is_own_session(&principal, caller) {
        return AuthRejection::PermissionDenied.into_response();
    }
    if !signed_in_recently(&principal) {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "recent_sign_in_required",
            "sign in again and repeat the request",
        )
        .into_response();
    }
    let period = body.and_then(|ApiJson(body)| {
        ActivityPeriod::new(body.from, body.to)
            .map_err(|error| ApiError::validation_field("from", error.to_string()))
    });
    let period = match period {
        Ok(period) => period,
        Err(error) => return error.into_response(),
    };
    match service.ask(&principal, period).await {
        Ok(request) => (
            StatusCode::ACCEPTED,
            NO_STORE,
            Json(ActivityArchiveRequestDto::from(request)),
        )
            .into_response(),
        Err(error) => refusal(error),
    }
}

#[utoipa::path(
    get, path = "/me/activity/archive-requests", security(("bearerAuth" = [])), tag = "activity",
    responses(
        (status = 200, description = "The caller's requests of the last 30 days, newest first", body = ActivityArchiveRequestsDto),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 403, description = "permission_denied: not the user's own session", body = ErrorEnvelope),
        (status = 503, description = "unavailable", body = ErrorEnvelope)
    )
)]
async fn list_archived_activity_requests<R, N, O>(
    State(service): State<ActivityArchiveService<R, N, O>>,
    principal: Principal,
    caller: Option<Extension<Caller>>,
) -> Response
where
    R: ActivityRequests,
    N: ActivityLabels,
    O: GrantOwner,
{
    if !is_own_session(&principal, caller) {
        return AuthRejection::PermissionDenied.into_response();
    }
    match service.list(&principal).await {
        Ok(requests) => {
            let items = requests.into_iter().map(Into::into).collect();
            (NO_STORE, Json(ActivityArchiveRequestsDto { items })).into_response()
        }
        Err(error) => refusal(error),
    }
}

#[utoipa::path(
    get, path = "/me/activity/archive-requests/{id}/result", security(("bearerAuth" = [])),
    tag = "activity",
    params(("id" = Uuid, Path, description = "The id of the request"), ResultQuery),
    responses(
        (status = 200, description = "One page of the result, newest first. A page can be empty and still have a next one", body = http::ActivityPageDto),
        (status = 400, description = "validation_failed", body = ErrorEnvelope),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 403, description = "permission_denied: not the user's own session", body = ErrorEnvelope),
        (status = 404, description = "not_found: no request of the caller has this id, or its result is not ready or gone", body = ErrorEnvelope),
        (status = 503, description = "unavailable", body = ErrorEnvelope)
    )
)]
async fn read_archived_activity<R, N, O>(
    State(service): State<ActivityArchiveService<R, N, O>>,
    principal: Principal,
    caller: Option<Extension<Caller>>,
    id: Result<ApiPath<Uuid>, ApiError>,
    query: Result<ApiQuery<ResultQuery>, ApiError>,
) -> Response
where
    R: ActivityRequests,
    N: ActivityLabels,
    O: GrantOwner,
{
    if !is_own_session(&principal, caller) {
        return AuthRejection::PermissionDenied.into_response();
    }
    let checked = id.and_then(|ApiPath(id)| {
        let ApiQuery(query) = query?;
        Ok((id, query.number()?))
    });
    let (id, number) = match checked {
        Ok(checked) => checked,
        Err(error) => return error.into_response(),
    };
    match service.read(&principal, id, number).await {
        Ok(Some(page)) => (NO_STORE, Json(ActivityPageDto::from(page))).into_response(),
        Ok(None) => ApiError::not_found("there is no such result").into_response(),
        Err(error) => refusal(error),
    }
}
