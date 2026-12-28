use crate::error_codes::SuiteErrorCode;
pub(super) use crate::services::SuiteApi;
use crate::{
    domain::LinkProtocolError,
    ports::SuiteStoreError,
    services::{SuiteServiceError, SuiteUser},
};
use axum::{
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use baukit_core::error_text::error_without_values;
use baukit_http::ApiError;
use std::sync::Arc;

/// Retry hint for a 503 while the database or the rate limiter cannot serve the request.
const STORAGE_RETRY_SECONDS: u64 = 5;

pub struct SuiteHttpState<A> {
    pub api: Arc<A>,
}
impl<A> Clone for SuiteHttpState<A> {
    fn clone(&self) -> Self {
        Self {
            api: Arc::clone(&self.api),
        }
    }
}

pub(super) struct Authenticated(pub SuiteUser);
impl<S: Send + Sync> FromRequestParts<S> for Authenticated {
    type Rejection = HttpError;
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<SuiteUser>()
            .cloned()
            .map(Self)
            .ok_or_else(|| ApiError::unauthenticated().into())
    }
}
pub(super) use baukit_http::ApiJson;

pub(super) struct HttpError(ApiError);
impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        self.0.into_response()
    }
}
impl From<ApiError> for HttpError {
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}
impl HttpError {
    pub(super) fn validation_with_code(code: SuiteErrorCode, message: &str) -> Self {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, code.as_str(), message).into()
    }
    pub(super) fn bad_request_with_code(code: SuiteErrorCode, message: &str) -> Self {
        ApiError::new(StatusCode::BAD_REQUEST, code.as_str(), message).into()
    }
    fn internal_response(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        tracing::error!(error = %error_without_values(&error), "Suite request failed");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            SuiteErrorCode::InternalServerError.as_str(),
            "Internal server error",
        )
        .into()
    }
    pub(super) fn internal(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::internal_response(error)
    }
}
#[track_caller]
fn unavailable(code: &str) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        "Suite is temporarily unavailable",
    )
    .with_retry_after(STORAGE_RETRY_SECONDS)
}
impl From<SuiteServiceError> for HttpError {
    fn from(error: SuiteServiceError) -> Self {
        use LinkProtocolError as P;
        use SuiteServiceError as E;
        use SuiteStoreError as S;
        let code = error.code();
        if error.is_database_outage() {
            return unavailable(code).service_wide().with_cause(error).into();
        }
        let status = match &error {
            E::Protocol(P::NotFound) | E::Store(S::NotFound) => StatusCode::NOT_FOUND,
            E::Protocol(P::ReturnUrlInvalid | P::PeerUnknown) => StatusCode::BAD_REQUEST,
            E::Protocol(P::Disabled) => StatusCode::FORBIDDEN,
            E::Protocol(P::AccountMismatch) | E::LinkInactive | E::Store(S::LinkInactive) => {
                StatusCode::CONFLICT
            }
            E::RateLimiter | E::Store(S::Timeout) => {
                return unavailable(code).with_cause(error).into();
            }
            E::SignatureInvalid => StatusCode::UNAUTHORIZED,
            E::LinkRevoked | E::Store(S::LinkRevoked) => StatusCode::GONE,
            E::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            E::PeerUnreachable => StatusCode::BAD_GATEWAY,
            E::RateLimited(_) | E::Store(S::ReplayTooSoon(_) | S::QuotaExceeded { .. }) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            E::ReplayWindow { .. }
            | E::Protocol(P::CodeInvalid | P::PayloadInvalid)
            | E::PayloadInvalid
            | E::Inbound(_)
            | E::Store(S::CodeInvalid | S::EventIdConflict | S::PayloadInvalid(_)) => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            _ => return Self::internal(error),
        };
        let mut api = ApiError::new(status, code, "Suite request failed");
        match error {
            E::Unavailable => {
                api = api.with_retry_after(crate::domain::SUITE_UNAVAILABLE_RETRY_SECONDS)
            }
            E::RateLimited(seconds) | E::Store(S::ReplayTooSoon(seconds)) => {
                api = api.with_retry_after(seconds)
            }
            E::Store(S::QuotaExceeded {
                retry_after_seconds,
            }) => api = api.with_retry_after(retry_after_seconds.max(1)),
            E::ReplayWindow { earliest, latest } => {
                api = api.with_details(std::collections::BTreeMap::from([
                    ("earliest".into(), serde_json::json!(earliest)),
                    ("latest".into(), serde_json::json!(latest)),
                ]))
            }
            _ => {}
        }
        api.into()
    }
}
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ErrorResponse {
    pub error: SuiteErrorBody,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SuiteErrorBody {
    code: SuiteErrorCode,
    message: String,
    request_id: String,
    details: std::collections::BTreeMap<String, serde_json::Value>,
}

pub(super) fn api<A: SuiteApi>(state: &SuiteHttpState<A>) -> Result<&A, HttpError> {
    Ok(state.api.as_ref())
}

pub(super) fn user(context: SuiteUser) -> Result<SuiteUser, HttpError> {
    Ok(context)
}

/// Documents the 503 of a database that is down on every suite route.
pub(super) struct DocumentedOutage;
impl utoipa::Modify for DocumentedOutage {
    fn modify(&self, document: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::{ContentBuilder, Ref, RefOr, response::ResponseBuilder};
        let response = ResponseBuilder::new()
            .description("suite_unavailable: retry after the seconds in `Retry-After`")
            .content(
                "application/json",
                ContentBuilder::new()
                    .schema(Some(Ref::from_schema_name("ErrorResponse")))
                    .build(),
            )
            .build();
        for item in document.paths.paths.values_mut() {
            for operation in [
                &mut item.get,
                &mut item.post,
                &mut item.patch,
                &mut item.delete,
            ]
            .into_iter()
            .flatten()
            {
                operation
                    .responses
                    .responses
                    .insert("503".to_owned(), RefOr::T(response.clone()));
            }
        }
    }
}
