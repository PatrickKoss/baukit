//! Operator hook that rotates a ring of data keys, for the private operations listener only.
//!
//! [`rotate_keys_router`] serves `POST /admin/keys/rotate` with a JSON body
//! `{"ring": "<name>"}`. It answers `202` and `{"rotation":"accepted"}` when the
//! next pass of the rotation loop makes a new key, and `200` and
//! `{"rotation":"already_running"}` when one is requested or under way, which
//! changes nothing. An unknown ring gets `404`. Every request needs
//! `Authorization: Bearer <token>` matching the admin token; a missing or wrong
//! token gets `401` in the standard error envelope. The route reads the token on
//! every request, so a reload replaces it. Merge the router into the
//! [`OpsRouter`](crate::OpsRouter) output that binds the private operations
//! port, never into the public router.
//!
//! ```no_run
//! # fn compose(ops: axum::Router, store: baukit_credential_vault::managed::PostgresKeyRingStore, token: baukit_config::LiveSecret) -> axum::Router {
//! use baukit_ops::keys_admin::rotate_keys_router;
//!
//! ops.merge(rotate_keys_router(store, token))
//! # }
//! ```

use std::{future::Future, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use baukit_config::LiveSecret;
use baukit_credential_vault::managed::{
    KeyRingStore, ManagedKeyError, PostgresKeyRingStore, RingName, RotationRequest,
};
use baukit_http::ApiError;
use serde::{Deserialize, Serialize};

use crate::admin_auth::bearer_matches;

/// Path of the rotation route.
pub const ROTATE_KEYS_PATH: &str = "/admin/keys/rotate";

const STORE_RETRY_AFTER: Duration = Duration::from_secs(5);

/// Port that asks the rotation loop of a ring for a new key.
pub trait KeyRotationRequests: Send + Sync + 'static {
    /// Requests a rotation of `ring`. `None` means that the ring does not exist.
    fn request_rotation(
        &self,
        ring: &RingName,
    ) -> impl Future<Output = Result<Option<RotationRequest>, ManagedKeyError>> + Send;
}

impl KeyRotationRequests for PostgresKeyRingStore {
    async fn request_rotation(
        &self,
        ring: &RingName,
    ) -> Result<Option<RotationRequest>, ManagedKeyError> {
        KeyRingStore::request_rotation(self, ring).await
    }
}

struct RotateState<R> {
    rings: Arc<R>,
    admin_token: LiveSecret,
}

impl<R> Clone for RotateState<R> {
    fn clone(&self) -> Self {
        Self {
            rings: Arc::clone(&self.rings),
            admin_token: self.admin_token.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RotateRequest {
    ring: String,
}

#[derive(Serialize)]
struct RotateResponse {
    rotation: &'static str,
}

/// Builds the rotation route guarded by `admin_token`.
pub fn rotate_keys_router<R: KeyRotationRequests>(rings: R, admin_token: LiveSecret) -> Router {
    Router::new()
        .route(ROTATE_KEYS_PATH, post(rotate_keys::<R>))
        .with_state(RotateState {
            rings: Arc::new(rings),
            admin_token,
        })
}

async fn rotate_keys<R: KeyRotationRequests>(
    State(state): State<RotateState<R>>,
    headers: HeaderMap,
    request: Result<Json<RotateRequest>, JsonRejection>,
) -> Response {
    if !bearer_matches(&headers, &state.admin_token) {
        return ApiError::unauthenticated().into_response();
    }
    let Ok(Json(request)) = request else {
        return ApiError::bad_request("body must be {\"ring\"}").into_response();
    };
    let Ok(ring) = RingName::new(request.ring) else {
        return unknown_ring();
    };
    match state.rings.request_rotation(&ring).await {
        Ok(Some(RotationRequest::Accepted)) => answer(StatusCode::ACCEPTED, "accepted"),
        Ok(Some(RotationRequest::AlreadyRunning)) => answer(StatusCode::OK, "already_running"),
        Ok(None) => unknown_ring(),
        Err(store_error) => {
            baukit_telemetry::tracing::error!(error = %store_error, %ring, "key rotation request failed");
            ApiError::unavailable(STORE_RETRY_AFTER).into_response()
        }
    }
}

fn answer(status: StatusCode, rotation: &'static str) -> Response {
    (status, Json(RotateResponse { rotation })).into_response()
}

fn unknown_ring() -> Response {
    ApiError::not_found("unknown key ring").into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use baukit_config::{ConfigLoader, Environment, PollOutcome, Secret};
    use tower::ServiceExt as _;

    use super::*;

    const TOKEN: &str = "ops-admin-token";
    const BODY_LIMIT: usize = 4096;
    const SESSIONS: &str = r#"{"ring":"sessions"}"#;

    /// One ring, `sessions`, whose loop never runs.
    #[derive(Clone, Default)]
    struct OneRing {
        requests: Arc<Mutex<usize>>,
        broken: bool,
    }

    impl OneRing {
        fn requests(&self) -> usize {
            *self.requests.lock().expect("requests")
        }
    }

    impl KeyRotationRequests for OneRing {
        async fn request_rotation(
            &self,
            ring: &RingName,
        ) -> Result<Option<RotationRequest>, ManagedKeyError> {
            if self.broken {
                return Err(ManagedKeyError::Storage("connection refused".into()));
            }
            if ring.as_str() != "sessions" {
                return Ok(None);
            }
            let mut requests = self.requests.lock().expect("requests");
            *requests += 1;
            Ok(Some(if *requests == 1 {
                RotationRequest::Accepted
            } else {
                RotationRequest::AlreadyRunning
            }))
        }
    }

    async fn rotate(
        rings: &OneRing,
        authorization: Option<&str>,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
        send(
            &rotate_keys_router(rings.clone(), token),
            authorization,
            body,
        )
        .await
    }

    async fn send(
        router: &Router,
        authorization: Option<&str>,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let mut request =
            Request::post(ROTATE_KEYS_PATH).header("content-type", "application/json");
        if let Some(authorization) = authorization {
            request = request.header("authorization", authorization);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body.to_owned())).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body");
        (status, serde_json::from_slice(&bytes).expect("json"))
    }

    async fn rotate_as_operator(rings: &OneRing, body: &str) -> (StatusCode, serde_json::Value) {
        rotate(rings, Some(&format!("Bearer {TOKEN}")), body).await
    }

    #[tokio::test]
    async fn missing_or_wrong_tokens_get_401_and_request_nothing() {
        let rings = OneRing::default();
        for authorization in [None, Some("Bearer wrong-token"), Some(TOKEN)] {
            let (status, body) = rotate(&rings, authorization, SESSIONS).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{authorization:?}");
            assert_eq!(body["error"]["code"], "unauthenticated");
        }
        assert_eq!(rings.requests(), 0);
    }

    #[tokio::test]
    async fn a_token_replaced_while_the_process_runs_stops_working_at_once() {
        let secrets = tempfile::tempdir().expect("secrets directory");
        let token_file = secrets.path().join("KEYS_APP__OPS__ADMIN_TOKEN");
        std::fs::write(&token_file, TOKEN).expect("token");
        let (config, reloader) = ConfigLoader::new("keys-app", Environment::Local)
            .expect("loader")
            .without_local_file()
            .without_dotenv()
            .secrets_dir(secrets.path())
            .load_reloadable::<()>()
            .expect("valid config");
        let token = config.ops.admin_token.expect("admin token");

        let rings = OneRing::default();
        let router = rotate_keys_router(rings.clone(), token);

        std::fs::write(&token_file, "rotated-token").expect("rotated token");
        assert!(matches!(reloader.poll(), PollOutcome::Changed(_)));

        let old = format!("Bearer {TOKEN}");
        let (status, _) = send(&router, Some(&old), SESSIONS).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(rings.requests(), 0);
        let (status, _) = send(&router, Some("Bearer rotated-token"), SESSIONS).await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn a_second_call_says_that_the_rotation_already_runs() {
        let rings = OneRing::default();
        let (status, body) = rotate_as_operator(&rings, SESSIONS).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body, serde_json::json!({"rotation": "accepted"}));
        let (status, body) = rotate_as_operator(&rings, SESSIONS).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, serde_json::json!({"rotation": "already_running"}));
    }

    #[tokio::test]
    async fn an_unknown_ring_is_404() {
        for body in [r#"{"ring":"other"}"#, r#"{"ring":"Not A Ring"}"#] {
            let (status, body) = rotate_as_operator(&OneRing::default(), body).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"]["code"], "not_found");
        }
    }

    #[tokio::test]
    async fn bad_bodies_are_400_and_request_nothing() {
        let rings = OneRing::default();
        for body in ["", "{}", r#"{"ring":"sessions","version":2}"#] {
            let (status, _) = rotate_as_operator(&rings, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
        assert_eq!(rings.requests(), 0);
    }

    #[tokio::test]
    async fn a_store_error_is_503_without_its_cause() {
        let rings = OneRing {
            broken: true,
            ..OneRing::default()
        };
        let (status, body) = rotate_as_operator(&rings, SESSIONS).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!body.to_string().contains("refused"));
    }
}
