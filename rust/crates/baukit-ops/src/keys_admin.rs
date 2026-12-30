//! Operator hook that rotates a ring of data keys, for the private operations listener only.
//!
//! [`rotate_keys_router`] serves `POST /admin/keys/rotate` with a JSON body
//! `{"ring": "<name>"}`. It answers `202` and `{"rotation":"accepted"}` when the
//! next pass of the rotation loop makes a new key, and `200` and
//! `{"rotation":"already_running"}` when one is requested or under way, which
//! changes nothing. An unknown ring gets `404`. Every request needs
//! `Authorization: Bearer <token>` matching the admin token; a missing or wrong
//! token gets `401` in the standard error envelope. The route reads the token on
//! every request, so a reload replaces it.
//!
//! [`audited_rotate_keys_router`] also records a `config_changed` audit event with actor
//! [`ADMIN_PRINCIPAL`] and key `rotate_keys:<ring>`, see [`AUDIT_KEY_PREFIX`], before it asks for
//! the rotation. So the entry also names a ring that does not exist or already rotates. When
//! recording fails, the route answers `503` and requests nothing.
//!
//! Merge the router into the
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
use baukit_audit::{AuditEvents, NoAuditEvents};
use baukit_config::LiveSecret;
use baukit_credential_vault::managed::{
    KeyRingStore, ManagedKeyError, PostgresKeyRingStore, RingName, RotationRequest,
};
use baukit_http::ApiError;
use serde::{Deserialize, Serialize};

use crate::{admin_auth::bearer_matches, operator_audit::record_operator_change};

pub use crate::operator_audit::ADMIN_PRINCIPAL;

/// Path of the rotation route.
pub const ROTATE_KEYS_PATH: &str = "/admin/keys/rotate";
/// What the audit key of a rotation request starts with. The name of the ring follows.
pub const AUDIT_KEY_PREFIX: &str = "rotate_keys:";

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

struct RotateState<R, A> {
    rings: Arc<R>,
    admin_token: LiveSecret,
    audit: A,
}

impl<R, A: Clone> Clone for RotateState<R, A> {
    fn clone(&self) -> Self {
        Self {
            rings: Arc::clone(&self.rings),
            admin_token: self.admin_token.clone(),
            audit: self.audit.clone(),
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

/// Builds the rotation route guarded by `admin_token`, without an audit log.
pub fn rotate_keys_router<R: KeyRotationRequests>(rings: R, admin_token: LiveSecret) -> Router {
    audited_rotate_keys_router(rings, admin_token, NoAuditEvents)
}

/// Builds the rotation route guarded by `admin_token` that records every request in `audit`.
pub fn audited_rotate_keys_router<R, A>(rings: R, admin_token: LiveSecret, audit: A) -> Router
where
    R: KeyRotationRequests,
    A: AuditEvents + Clone + 'static,
{
    Router::new()
        .route(ROTATE_KEYS_PATH, post(rotate_keys::<R, A>))
        .with_state(RotateState {
            rings: Arc::new(rings),
            admin_token,
            audit,
        })
}

async fn rotate_keys<R, A>(
    State(state): State<RotateState<R, A>>,
    headers: HeaderMap,
    request: Result<Json<RotateRequest>, JsonRejection>,
) -> Response
where
    R: KeyRotationRequests,
    A: AuditEvents,
{
    if !bearer_matches(&headers, &state.admin_token) {
        return ApiError::unauthenticated().into_response();
    }
    let Ok(Json(request)) = request else {
        return ApiError::bad_request("body must be {\"ring\"}").into_response();
    };
    let Ok(ring) = RingName::new(request.ring) else {
        return unknown_ring();
    };
    let key = format!("{AUDIT_KEY_PREFIX}{ring}");
    if let Err(unavailable) = record_operator_change(&state.audit, &key).await {
        return unavailable.into_response();
    }
    match state.rings.request_rotation(&ring).await {
        Ok(Some(RotationRequest::Accepted)) => answer(StatusCode::ACCEPTED, "accepted"),
        Ok(Some(RotationRequest::AlreadyRunning)) => answer(StatusCode::OK, "already_running"),
        Ok(None) => unknown_ring(),
        Err(store_error) => ApiError::unavailable(STORE_RETRY_AFTER)
            .with_cause(store_error)
            .into_response(),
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
    use axum::http::{Request, header::RETRY_AFTER};
    use baukit_audit::{AuditAction, AuditError};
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

    /// Keeps the actor and the key of every recorded change, or fails every record.
    #[derive(Clone, Default)]
    struct Entries {
        entries: Arc<Mutex<Vec<(String, String)>>>,
        broken: bool,
    }

    impl Entries {
        fn take(&self) -> Vec<(String, String)> {
            std::mem::take(&mut self.entries.lock().expect("entries"))
        }
    }

    impl AuditEvents for Entries {
        async fn record(
            &self,
            action: AuditAction<'_>,
            _at: jiff::Timestamp,
        ) -> Result<(), AuditError> {
            if self.broken {
                return Err(AuditError::Store("connection refused".into()));
            }
            let AuditAction::ConfigChanged {
                actor: Some(actor),
                key,
            } = action
            else {
                panic!("not an operator's change: {}", action.event_type());
            };
            let entry = (actor.to_owned(), key.as_str().to_owned());
            self.entries.lock().expect("entries").push(entry);
            Ok(())
        }
    }

    const LONGEST_RING: &str = "a23456789_123456789_123456789_123456789_12345678";

    fn audited(rings: &OneRing, audit: &Entries) -> Router {
        let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
        audited_rotate_keys_router(rings.clone(), token, audit.clone())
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
        let (status, _, body) = send_for_headers(router, authorization, body).await;
        (status, body)
    }

    async fn send_for_headers(
        router: &Router,
        authorization: Option<&str>,
        body: &str,
    ) -> (StatusCode, HeaderMap, serde_json::Value) {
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
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body");
        let body = serde_json::from_slice(&bytes).expect("json");
        (status, headers, body)
    }

    async fn rotate_as_operator(rings: &OneRing, body: &str) -> (StatusCode, serde_json::Value) {
        rotate(rings, Some(&format!("Bearer {TOKEN}")), body).await
    }

    #[tokio::test]
    async fn missing_or_wrong_tokens_get_401_and_request_nothing() {
        let rings = OneRing::default();
        let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
        let router = rotate_keys_router(rings.clone(), token);
        for authorization in [None, Some("Bearer wrong-token"), Some(TOKEN)] {
            let (status, headers, body) = send_for_headers(&router, authorization, SESSIONS).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{authorization:?}");
            assert_eq!(headers["www-authenticate"], "Bearer", "{authorization:?}");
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
    #[tokio::test]
    async fn each_request_records_one_change_of_its_ring_by_the_operator() {
        let (rings, audit) = (OneRing::default(), Entries::default());
        let router = audited(&rings, &audit);
        let token = format!("Bearer {TOKEN}");
        for (body, expected, key) in [
            (SESSIONS, StatusCode::ACCEPTED, "rotate_keys:sessions"),
            (SESSIONS, StatusCode::OK, "rotate_keys:sessions"),
            (
                r#"{"ring":"other"}"#,
                StatusCode::NOT_FOUND,
                "rotate_keys:other",
            ),
            (
                &format!(r#"{{"ring":"{LONGEST_RING}"}}"#),
                StatusCode::NOT_FOUND,
                &format!("rotate_keys:{LONGEST_RING}"),
            ),
        ] {
            let (status, _) = send(&router, Some(&token), body).await;
            assert_eq!(status, expected, "{body}");
            let entry = (ADMIN_PRINCIPAL.to_owned(), key.to_owned());
            assert_eq!(audit.take(), vec![entry], "{body}");
        }
    }

    #[tokio::test]
    async fn a_failed_record_is_503_and_requests_nothing() {
        let rings = OneRing::default();
        let audit = Entries {
            broken: true,
            ..Entries::default()
        };
        let token = format!("Bearer {TOKEN}");
        let (status, headers, body) =
            send_for_headers(&audited(&rings, &audit), Some(&token), SESSIONS).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[RETRY_AFTER], "5");
        assert_eq!(body["error"]["code"], "audit_unavailable");
        assert_eq!(rings.requests(), 0);
    }

    #[tokio::test]
    async fn refused_requests_record_nothing() {
        let (rings, audit) = (OneRing::default(), Entries::default());
        let router = audited(&rings, &audit);
        let token = format!("Bearer {TOKEN}");
        for (authorization, body) in [
            ("Bearer wrong-token", SESSIONS),
            (token.as_str(), "{}"),
            (token.as_str(), r#"{"ring":"Not A Ring"}"#),
        ] {
            let (status, _) = send(&router, Some(authorization), body).await;
            assert!(status.is_client_error(), "{body}");
        }
        assert_eq!(audit.take(), Vec::new());
    }
}
