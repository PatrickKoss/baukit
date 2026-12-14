//! The route a device without a session uses to stop its notifications.

use std::sync::Arc;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::post,
};
use baukit_http::ApiError;
use baukit_ratelimit::{RateLimitFailMode, RateLimitOptions, RateLimitStore};
use serde::Deserialize;

use crate::{DeviceInstallSecret, DeviceRegistry, DeviceToken};

/// Path a device without a session posts its token and install secret to.
pub const PUSH_SIGN_OFF_ROUTE: &str = "/push/sign-off";

const MAX_BODY_BYTES: usize = 2 * 1024;
const INVALID_REQUEST: &str = "The sign-off request is invalid";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignOffRequest {
    token: String,
    install_secret: String,
}

impl SignOffRequest {
    fn parse(body: &[u8]) -> Option<(DeviceToken, DeviceInstallSecret)> {
        let request = serde_json::from_slice::<Self>(body).ok()?;
        Some((
            DeviceToken::new(request.token).ok()?,
            DeviceInstallSecret::new(request.install_secret).ok()?,
        ))
    }
}

/// Serves `POST` [`PUSH_SIGN_OFF_ROUTE`] without authentication.
///
/// The JSON body is `{"token": "...", "installSecret": "..."}`. A well-formed request gets `204`
/// whether it removed the device, named an unknown one or sent the wrong secret, so the answer
/// tells nobody which tokens exist. A malformed body gets `400`.
///
/// The route carries its own limiter for each client IP, with the quota in `limits`. It limits
/// also when `limits` turns the IP scope off, and refuses requests while `store` is down. Merge
/// it outside the API's limiter, or each request counts twice.
pub fn push_sign_off_router<Registry, Store>(
    registry: Registry,
    store: Store,
    mut limits: RateLimitOptions,
) -> Router
where
    Registry: DeviceRegistry,
    Store: RateLimitStore,
{
    limits.ip.enabled = true;
    limits.fail_mode = RateLimitFailMode::Closed;
    let router = Router::new()
        .route(PUSH_SIGN_OFF_ROUTE, post(sign_off::<Registry>))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(Arc::new(registry));
    baukit_ratelimit::layers(router, store, limits)
}

async fn sign_off<Registry: DeviceRegistry>(
    State(registry): State<Arc<Registry>>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let (token, secret) =
        SignOffRequest::parse(&body).ok_or_else(|| ApiError::bad_request(INVALID_REQUEST))?;
    registry
        .unregister_installation(token, secret)
        .await
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}
