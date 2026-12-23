use std::time::Duration;

use axum::{
    Json, Router,
    extract::{FromRef, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_auth::{HasAuthState, Principal};
use baukit_core::clock::{Clock, SystemClock};
use baukit_erasure::ErasureError;
use baukit_http::{ApiError, ApiJson, ApiPath, ErrorEnvelope};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    ConsentDecision, ConsentError, ConsentRecord, ConsentService, ConsentSource, ConsentStore,
    PolicyVersion, Purpose, global_privacy_control,
};

/// The Global Privacy Control request header.
pub const GPC_HEADER: &str = "sec-gpc";

const STORE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// A decision as the API returns it.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConsentDecisionDto {
    /// The account agreed.
    Granted,
    /// The account withdrew or refused.
    Withdrawn,
}

/// Who made a decision.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConsentSourceDto {
    /// The account in the product.
    User,
    /// A `Sec-GPC: 1` request.
    GlobalPrivacyControl,
}

/// One stored decision.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentRecordDto {
    purpose: String,
    decision: ConsentDecisionDto,
    policy_version: String,
    source: ConsentSourceDto,
    /// RFC 3339 in UTC.
    recorded_at: String,
}

impl From<ConsentRecord> for ConsentRecordDto {
    fn from(record: ConsentRecord) -> Self {
        Self {
            purpose: record.purpose.into(),
            decision: match record.decision {
                ConsentDecision::Granted => ConsentDecisionDto::Granted,
                ConsentDecision::Withdrawn => ConsentDecisionDto::Withdrawn,
            },
            policy_version: record.policy_version.into(),
            source: match record.source {
                ConsentSource::User => ConsentSourceDto::User,
                ConsentSource::GlobalPrivacyControl => ConsentSourceDto::GlobalPrivacyControl,
            },
            recorded_at: record.recorded_at.to_string(),
        }
    }
}

/// The policy and the caller's latest decision per purpose.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConsentStateDto {
    policy_version: String,
    /// Purposes that ask for consent.
    purposes: Vec<String>,
    /// Purposes that need no consent.
    exempt: Vec<String>,
    consents: Vec<ConsentRecordDto>,
}

/// Every decision of the caller, oldest first.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ConsentHistoryDto {
    records: Vec<ConsentRecordDto>,
}

/// A grant or withdrawal under the policy version the caller saw.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConsentDecisionRequest {
    decision: ConsentDecisionDto,
    policy_version: String,
}

/// The consent routes for an OpenAPI document. Merge it before applying error response rules.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(current_consents, consent_history, decide_consent),
    components(schemas(
        ConsentStateDto,
        ConsentHistoryDto,
        ConsentRecordDto,
        ConsentDecisionRequest,
        ConsentDecisionDto,
        ConsentSourceDto
    )),
    tags((name = "consent", description = "The caller's consent record"))
)]
pub struct ConsentOpenApi;

/// `GET /me/consents`, `GET /me/consents/history` and `PUT /me/consents/{purpose}` for the
/// authenticated caller. Every route reads and writes only the principal's own records. Mount
/// them inside the product's authentication and rate-limit layers. Decisions are recorded at the
/// system time; [`consent_routes_with_clock`] takes another clock.
pub fn consent_routes<St, S>() -> Router<St>
where
    St: HasAuthState + Clone + Send + Sync + 'static,
    S: ConsentStore + Clone + 'static,
    ConsentService<S>: FromRef<St>,
{
    consent_routes_with_clock::<St, S, SystemClock>()
}

/// [`consent_routes`] for a state that holds a [`ConsentService::with_clock`] service. Decisions
/// are recorded at that clock's time.
pub fn consent_routes_with_clock<St, S, C>() -> Router<St>
where
    St: HasAuthState + Clone + Send + Sync + 'static,
    S: ConsentStore + Clone + 'static,
    C: Clock + Clone,
    ConsentService<S, C>: FromRef<St>,
{
    Router::new()
        .route("/me/consents", get(current_consents::<S, C>))
        .route("/me/consents/history", get(consent_history::<S, C>))
        .route(
            "/me/consents/{purpose}",
            axum::routing::put(decide_consent::<S, C>),
        )
}

/// Middleware that records the opt-outs of a `Sec-GPC: 1` request for the authenticated
/// principal before the handler runs. Apply it with `middleware::from_fn_with_state` after the
/// authentication layer. Requests without a principal pass through unchanged.
///
/// # Errors
///
/// A 503 envelope when the store cannot record the opt-out, so no handler runs as if the
/// signal had been honoured.
pub async fn record_global_privacy_control<S: ConsentStore>(
    service: State<ConsentService<S>>,
    request: Request,
    next: Next,
) -> Response {
    record_global_privacy_control_with_clock(service, request, next).await
}

/// [`record_global_privacy_control`] for a [`ConsentService::with_clock`] service.
///
/// # Errors
///
/// Fails like [`record_global_privacy_control`].
pub async fn record_global_privacy_control_with_clock<S: ConsentStore, C: Clock>(
    State(service): State<ConsentService<S, C>>,
    request: Request,
    next: Next,
) -> Response {
    if has_signal(request.headers())
        && let Some(principal) = request.extensions().get::<Principal>()
        && let Err(error) = service
            .honour_global_privacy_control(principal.subject(), service.clock().now())
            .await
    {
        return api_error(error).into_response();
    }
    next.run(request).await
}

fn has_signal(headers: &HeaderMap) -> bool {
    global_privacy_control(headers.get(GPC_HEADER).map(|value| value.as_bytes()))
}

fn profile_erased(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(error.downcast_ref(), Some(ErasureError::ProfileErased))
}

fn api_error(error: ConsentError) -> ApiError {
    match error {
        ConsentError::InvalidPurpose | ConsentError::UnknownPurpose => ApiError::new(
            StatusCode::NOT_FOUND,
            "consent_purpose_unknown",
            "The purpose is not in the consent policy",
        ),
        ConsentError::ExemptPurpose => ApiError::new(
            StatusCode::CONFLICT,
            "consent_purpose_exempt",
            "The purpose needs no consent",
        ),
        ConsentError::InvalidPolicyVersion | ConsentError::StalePolicyVersion => ApiError::new(
            StatusCode::CONFLICT,
            "consent_policy_version_stale",
            "The policy version is not the current one",
        ),
        ConsentError::ConflictsWithGlobalPrivacyControl => ApiError::new(
            StatusCode::CONFLICT,
            "consent_global_privacy_control_conflict",
            "The request opts out of this purpose with Global Privacy Control",
        ),
        ConsentError::Store(error) if profile_erased(error.as_ref()) => {
            tracing::info!("consent refused for a session of an erased profile");
            ErasureError::ProfileErased.into()
        }
        error @ (ConsentError::InvalidPolicy(_)
        | ConsentError::Corrupt(_)
        | ConsentError::Store(_)) => {
            tracing::error!(%error, "consent store unavailable");
            ApiError::unavailable(STORE_RETRY_AFTER)
        }
    }
}

#[utoipa::path(
    get, path = "/me/consents", security(("bearerAuth" = [])), tag = "consent",
    params(("Sec-GPC" = Option<String>, Header, description = "1 records an opt-out of the sale and share purposes first")),
    responses(
        (status = 200, description = "The policy and the caller's latest decision per purpose", body = ConsentStateDto),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope)
    )
)]
async fn current_consents<S, C>(
    State(service): State<ConsentService<S, C>>,
    principal: Principal,
    headers: HeaderMap,
) -> Result<Json<ConsentStateDto>, ApiError>
where
    S: ConsentStore,
    C: Clock,
{
    if has_signal(&headers) {
        service
            .honour_global_privacy_control(principal.subject(), service.clock().now())
            .await
            .map_err(api_error)?;
    }
    let consents = service
        .current(principal.subject())
        .await
        .map_err(api_error)?;
    let policy = service.policy();
    Ok(Json(ConsentStateDto {
        policy_version: policy.version().as_str().to_owned(),
        purposes: policy
            .consentable()
            .map(|p| p.as_str().to_owned())
            .collect(),
        exempt: policy
            .exempt()
            .iter()
            .map(|p| p.as_str().to_owned())
            .collect(),
        consents: consents.into_iter().map(Into::into).collect(),
    }))
}

#[utoipa::path(
    get, path = "/me/consents/history", security(("bearerAuth" = [])), tag = "consent",
    responses(
        (status = 200, description = "Every decision of the caller, oldest first", body = ConsentHistoryDto),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope)
    )
)]
async fn consent_history<S, C>(
    State(service): State<ConsentService<S, C>>,
    principal: Principal,
) -> Result<Json<ConsentHistoryDto>, ApiError>
where
    S: ConsentStore,
    C: Clock,
{
    let records = service
        .history(principal.subject())
        .await
        .map_err(api_error)?;
    Ok(Json(ConsentHistoryDto {
        records: records.into_iter().map(Into::into).collect(),
    }))
}

#[utoipa::path(
    put, path = "/me/consents/{purpose}", security(("bearerAuth" = [])), tag = "consent",
    params(
        ("purpose" = String, Path, description = "A purpose from the consent policy"),
        ("Sec-GPC" = Option<String>, Header, description = "1 refuses a grant for the sale and share purposes")
    ),
    request_body = ConsentDecisionRequest,
    responses(
        (status = 200, description = "The caller's latest decision per purpose", body = [ConsentRecordDto]),
        (status = 401, description = "unauthenticated", body = ErrorEnvelope),
        (status = 404, description = "consent_purpose_unknown", body = ErrorEnvelope),
        (status = 409, description = "consent_purpose_exempt, consent_policy_version_stale or consent_global_privacy_control_conflict", body = ErrorEnvelope)
    )
)]
async fn decide_consent<S, C>(
    State(service): State<ConsentService<S, C>>,
    principal: Principal,
    headers: HeaderMap,
    ApiPath(purpose): ApiPath<String>,
    ApiJson(request): ApiJson<ConsentDecisionRequest>,
) -> Result<Json<Vec<ConsentRecordDto>>, ApiError>
where
    S: ConsentStore,
    C: Clock,
{
    let purpose = Purpose::new(&purpose).map_err(api_error)?;
    let version = PolicyVersion::new(&request.policy_version).map_err(api_error)?;
    let decision = match request.decision {
        ConsentDecisionDto::Granted => ConsentDecision::Granted,
        ConsentDecisionDto::Withdrawn => ConsentDecision::Withdrawn,
    };
    let current = service
        .decide(
            principal.subject(),
            purpose,
            decision,
            version,
            has_signal(&headers),
            service.clock().now(),
        )
        .await
        .map_err(api_error)?;
    Ok(Json(current.into_iter().map(Into::into).collect()))
}
