use baukit_core::clock::Clock;
use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{
        HeaderMap, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use baukit_auth::Principal;
use baukit_http::ApiError;
use uuid::Uuid;

use super::{
    DataSubjectError, DataSubjectExportProduct, DataSubjectProduct, PostgresDataSubjectStore,
};
use crate::{
    DataSubjectRequest, OperationKind, codes, normalize_request, validate_idempotency_key,
};

struct RouterState<P, D, X, A, C> {
    store: PostgresDataSubjectStore<D, X, A, C>,
    product: Arc<P>,
}

impl<P, D, X, A, C> Clone for RouterState<P, D, X, A, C> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            product: Arc::clone(&self.product),
        }
    }
}

/// Enabled operation POST, status and part routes. Mount behind the product's authentication middleware.
/// Missing principals are still rejected with the standard 401 envelope.
pub fn authenticated_routes<P, D, X, A, C>(
    store: PostgresDataSubjectStore<D, X, A, C>,
    product: Arc<P>,
) -> Router
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    let mut router = Router::new()
        .route(
            "/api/v1/data-subject/erasures",
            post(start_erasure::<P, D, X, A, C>),
        )
        .route(
            "/api/v1/data-subject/erasures/{operationId}",
            get(erasure_status::<P, D, X, A, C>),
        );
    if store.config.export_product.is_some() {
        router = router
            .route(
                "/api/v1/data-subject/exports",
                post(start_export::<P, D, X, A, C>),
            )
            .route(
                "/api/v1/data-subject/exports/{operationId}",
                get(export_status::<P, D, X, A, C>),
            )
            .route(
                "/api/v1/data-subject/exports/{operationId}/parts/{partNumber}",
                get(export_part::<P, D, X, A, C>),
            );
    }
    router.with_state(RouterState { store, product })
}

/// Unauthenticated discovery with `Cache-Control: public, max-age=300`.
pub fn discovery_routes<D, X, A, C>(store: PostgresDataSubjectStore<D, X, A, C>) -> Router
where
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: Send + Sync + 'static,
{
    Router::new()
        .route(
            "/.well-known/baukit/data-subject",
            get(discovery::<D, X, A, C>),
        )
        .with_state(store)
}

async fn discovery<D, X, A, C: Clock>(
    State(store): State<PostgresDataSubjectStore<D, X, A, C>>,
) -> impl IntoResponse {
    (
        [(CACHE_CONTROL, "public, max-age=300")],
        Json(store.discovery()),
    )
}

const AUTH0_CLIENT_SUBJECT_SUFFIX: &str = "@clients";

/// A client-credentials token names the client itself as its subject: `sub` equals the
/// client id (Okta, Baukit test issuers, a Keycloak hardcoded `sub` mapper) or the Auth0
/// form `{client_id}@clients`. A user token from the same client has a user subject.
fn is_client_credentials_subject(subject: &str, client: &str) -> bool {
    subject == client
        || subject
            .strip_suffix(AUTH0_CLIENT_SUBJECT_SUFFIX)
            .is_some_and(|prefix| prefix == client)
}

fn authorize<D, X, A, C>(
    store: &PostgresDataSubjectStore<D, X, A, C>,
    principal: Option<Extension<Principal>>,
    kind: OperationKind,
) -> Result<String, ApiError> {
    let Extension(principal) = principal.ok_or_else(ApiError::unauthenticated)?;
    let client = principal
        .client_id()
        .filter(|id| store.config.allowed_client_ids.contains(*id));
    let Some(client) = client.filter(|client| {
        principal.grants().is_none() && is_client_credentials_subject(principal.subject(), client)
    }) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            codes::CLIENT_NOT_ALLOWED,
            "The machine client is not allowed",
        ));
    };
    let scope = match kind {
        OperationKind::Erasure => "data-subject.erase",
        OperationKind::Export => "data-subject.export",
    };
    if !principal.scopes().contains(scope) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            codes::INSUFFICIENT_SCOPE,
            "The required scope is missing",
        ));
    }
    Ok(client.to_owned())
}

async fn start_erasure<P, D, X, A, C>(
    State(state): State<RouterState<P, D, X, A, C>>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    body: Result<Json<DataSubjectRequest>, JsonRejection>,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    start_operation(state, principal, headers, body, OperationKind::Erasure).await
}

async fn start_export<P, D, X, A, C>(
    State(state): State<RouterState<P, D, X, A, C>>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    body: Result<Json<DataSubjectRequest>, JsonRejection>,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    start_operation(state, principal, headers, body, OperationKind::Export).await
}

async fn start_operation<P, D, X, A, C>(
    state: RouterState<P, D, X, A, C>,
    principal: Option<Extension<Principal>>,
    headers: HeaderMap,
    body: Result<Json<DataSubjectRequest>, JsonRejection>,
    kind: OperationKind,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    let client = authorize(&state.store, principal, kind)?;
    let values = headers.get_all("Idempotency-Key");
    let key = values
        .iter()
        .next()
        .and_then(|header| header.to_str().ok())
        .filter(|key| values.iter().count() == 1 && validate_idempotency_key(Some(key)).is_ok());
    let Some(key) = key else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            codes::IDEMPOTENCY_KEY_INVALID,
            "A valid Idempotency-Key is required",
        ));
    };
    let Json(request) = body.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::REQUEST_INVALID,
            "The data subject request is invalid",
        )
    })?;
    let request = normalize_request(
        &request,
        &state.store.config.limits,
        &state.store.config.identifier_types,
    )
    .map_err(|error| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            error.code(),
            "The data subject request is invalid",
        )
    })?;
    let operation = match kind {
        OperationKind::Erasure => {
            state
                .store
                .start_erasure(&client, key, &request, state.product.as_ref())
                .await
        }
        OperationKind::Export => state.store.start_export(&client, key, &request).await,
    }
    .map_err(api_error)?;
    let status = if operation.status.is_terminal() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(operation)).into_response())
}

async fn erasure_status<P, D, X, A, C>(
    State(state): State<RouterState<P, D, X, A, C>>,
    principal: Option<Extension<Principal>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    operation_status(state, principal, id, OperationKind::Erasure).await
}

async fn export_status<P, D, X, A, C>(
    State(state): State<RouterState<P, D, X, A, C>>,
    principal: Option<Extension<Principal>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    operation_status(state, principal, id, OperationKind::Export).await
}

async fn operation_status<P, D, X, A, C>(
    state: RouterState<P, D, X, A, C>,
    principal: Option<Extension<Principal>>,
    id: String,
    kind: OperationKind,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    let client = authorize(&state.store, principal, kind)?;
    let id = Uuid::parse_str(&id).map_err(|_| not_found())?;
    let operation = state
        .store
        .status(&client, kind, id)
        .await
        .map_err(api_error)?
        .ok_or_else(not_found)?;
    Ok(Json(operation).into_response())
}

async fn export_part<P, D, X, A, C>(
    State(state): State<RouterState<P, D, X, A, C>>,
    principal: Option<Extension<Principal>>,
    Path((id, number)): Path<(String, String)>,
) -> Result<Response, ApiError>
where
    P: DataSubjectProduct,
    D: Send + Sync + 'static,
    A: Send + Sync + 'static,
    C: Clock,
    X: DataSubjectExportProduct,
{
    let client = authorize(&state.store, principal, OperationKind::Export)?;
    let id = Uuid::parse_str(&id).map_err(|_| not_found())?;
    let number = number.parse::<u32>().map_err(|_| not_found())?;
    let bytes = state
        .store
        .export_part(
            &client,
            id,
            number,
            state.store.config.erasure.clock().now(),
        )
        .await
        .map_err(api_error)?
        .ok_or_else(not_found)?;
    Ok((
        [
            (CONTENT_TYPE, "application/json"),
            (CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        codes::OPERATION_NOT_FOUND,
        "The data subject operation was not found",
    )
}

/// Retry hint for a 503 while PostgreSQL or its pool cannot serve the request.
const DATABASE_RETRY_AFTER: Duration = Duration::from_secs(5);

fn api_error(error: DataSubjectError) -> ApiError {
    match error {
        DataSubjectError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            codes::IDEMPOTENCY_CONFLICT,
            "The key was used with a different request",
        ),
        DataSubjectError::ExportNotReady => ApiError::new(
            StatusCode::CONFLICT,
            codes::EXPORT_NOT_READY,
            "The export is not ready",
        ),
        DataSubjectError::ExportExpired => ApiError::new(
            StatusCode::GONE,
            codes::EXPORT_EXPIRED,
            "The export part has expired",
        ),
        DataSubjectError::Unavailable => ApiError::unavailable(DATABASE_RETRY_AFTER).service_wide(),
        _ => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "An internal error occurred",
        ),
    }
}

#[cfg(test)]
mod tests {
    use axum::http::header::RETRY_AFTER;
    use baukit_http::X_BAUKIT_UNAVAILABLE_SCOPE;
    use baukit_jobs::StoreError;

    use super::*;

    #[test]
    fn a_database_outage_asks_the_client_to_retry() {
        for error in [
            DataSubjectError::from(sqlx::Error::PoolTimedOut),
            DataSubjectError::from(StoreError::Database(sqlx::Error::PoolClosed)),
        ] {
            let response = api_error(error).into_response();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()[RETRY_AFTER], "5");
            assert_eq!(response.headers()[X_BAUKIT_UNAVAILABLE_SCOPE], "service");
        }
        let refused = DataSubjectError::from(sqlx::Error::RowNotFound);
        assert_eq!(
            api_error(refused).into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
