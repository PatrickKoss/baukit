//! Operator route that raises the log filter for a bounded time, for the private operations
//! listener only.
//!
//! [`log_level_router`] serves `PUT /ops/log-level` with a JSON body
//! `{"filter": "orders=debug", "ttlSeconds": 120}`. The directives go on top of the configured
//! filter, and the configured filter comes back once `ttlSeconds` (default 300, at most 3600) have
//! passed or when the next `PUT` replaces the override. Every request needs
//! `Authorization: Bearer <token>` matching the operations admin token; a missing or wrong token
//! gets `401`. Bodies above [`MAX_BODY_BYTES`] get `413`. Merge the router into the
//! [`OpsRouter`](crate::OpsRouter) output behind a rate limiter, never into the public router.
//!
//! ```no_run
//! # fn compose(ops: axum::Router, telemetry: &baukit_telemetry::Telemetry, token: baukit_config::Secret<String>) -> axum::Router {
//! use baukit_ops::log_level::log_level_router;
//!
//! ops.merge(log_level_router(telemetry.log_level().clone(), token))
//! # }
//! ```

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::put,
};
use baukit_config::Secret;
use baukit_http::ApiError;
use baukit_telemetry::{DEFAULT_LOG_LEVEL_TTL, LogLevelControl, LogLevelError};
use serde::{Deserialize, Serialize};

use crate::admin_auth::bearer_matches;

/// Path of the log-level route.
pub const LOG_LEVEL_PATH: &str = "/ops/log-level";
/// Largest request body the route reads, in bytes.
pub const MAX_BODY_BYTES: usize = 1024;
/// The principal the log line names: the holder of the operations admin token.
pub const ADMIN_PRINCIPAL: &str = "ops-admin-token";

#[derive(Clone)]
struct LogLevelState {
    control: LogLevelControl,
    admin_token: Arc<Secret<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LogLevelRequest {
    filter: String,
    ttl_seconds: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogLevelResponse {
    filter: String,
    base_filter: String,
    ttl_seconds: u64,
}

/// Builds the log-level route guarded by `admin_token`.
pub fn log_level_router(control: LogLevelControl, admin_token: Secret<String>) -> Router {
    Router::new()
        .route(LOG_LEVEL_PATH, put(set_log_level))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(LogLevelState {
            control,
            admin_token: Arc::new(admin_token),
        })
}

async fn set_log_level(
    State(state): State<LogLevelState>,
    headers: HeaderMap,
    request: Result<Json<LogLevelRequest>, JsonRejection>,
) -> Response {
    if !bearer_matches(&headers, &state.admin_token) {
        return ApiError::unauthenticated().into_response();
    }
    let request = match request {
        Ok(Json(request)) => request,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "body is too large",
            )
            .into_response();
        }
        Err(_) => {
            return ApiError::bad_request("body must be {\"filter\", \"ttlSeconds\"}")
                .into_response();
        }
    };
    let ttl = request
        .ttl_seconds
        .map_or(DEFAULT_LOG_LEVEL_TTL, Duration::from_secs);
    match state.control.raise(&request.filter, ttl) {
        Ok(()) => {
            let filter = request.filter.trim().to_owned();
            tracing::info!(
                principal = ADMIN_PRINCIPAL,
                filter = %filter,
                ttl_seconds = ttl.as_secs(),
                "log level raised"
            );
            let response = LogLevelResponse {
                filter,
                base_filter: state.control.base_filter().to_owned(),
                ttl_seconds: ttl.as_secs(),
            };
            (StatusCode::OK, Json(response)).into_response()
        }
        Err(error @ (LogLevelError::NoRuntime | LogLevelError::Reload(_))) => {
            ApiError::internal(error).into_response()
        }
        Err(error) => ApiError::bad_request(error.to_string()).into_response(),
    }
}
