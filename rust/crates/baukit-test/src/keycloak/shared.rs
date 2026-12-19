use std::{
    fmt,
    time::{Duration, Instant},
};

use reqwest::StatusCode;
use serde_json::Value;

use super::{KeycloakTestError, REQUEST_TIMEOUT};

const READINESS_TIMEOUT: Duration = Duration::from_secs(60);
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(250);
const DROP_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct SharedKeycloakRealm {
    base_url: String,
    realm: String,
    admin_username: String,
    admin_password: String,
    deleted: bool,
}

impl SharedKeycloakRealm {
    pub(super) async fn create(
        base_url: &str,
        admin_username: &str,
        admin_password: &str,
        realm_json: &[u8],
    ) -> Result<Self, KeycloakTestError> {
        let base_url = normalize_base_url(base_url)?;
        let realm = format!("baukit-test-{}", uuid::Uuid::new_v4().simple());
        let payload = rewrite_realm_json(realm_json, &realm)?;
        let http = crate::test_http_client().timeout(REQUEST_TIMEOUT).build()?;
        let token =
            admin_token_when_ready(&http, &base_url, admin_username, admin_password).await?;
        http.post(format!("{base_url}/admin/realms"))
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await?
            .error_for_status()?;
        Ok(Self {
            base_url,
            realm,
            admin_username: admin_username.to_owned(),
            admin_password: admin_password.to_owned(),
            deleted: false,
        })
    }

    pub(super) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(super) fn realm(&self) -> &str {
        &self.realm
    }

    pub(super) fn admin_username(&self) -> &str {
        &self.admin_username
    }

    pub(super) fn admin_password(&self) -> &str {
        &self.admin_password
    }
}

impl fmt::Debug for SharedKeycloakRealm {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedKeycloakRealm")
            .field("base_url", &self.base_url)
            .field("realm", &self.realm)
            .field("admin_username", &self.admin_username)
            .field("admin_password", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Drop for SharedKeycloakRealm {
    fn drop(&mut self) {
        if self.deleted {
            return;
        }
        self.deleted = true;
        let base_url = self.base_url.clone();
        let realm = self.realm.clone();
        let admin_username = self.admin_username.clone();
        let admin_password = self.admin_password.clone();
        let cleanup = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let _ = runtime.block_on(async {
                tokio::time::timeout(
                    DROP_TIMEOUT,
                    delete_realm(&base_url, &realm, &admin_username, &admin_password),
                )
                .await
            });
        });
        let _ = cleanup.join();
    }
}

pub(super) async fn request_admin_token(
    http: &reqwest::Client,
    base_url: &str,
    admin_username: &str,
    admin_password: &str,
) -> Result<String, KeycloakTestError> {
    let login: Value = http
        .post(format!(
            "{base_url}/realms/master/protocol/openid-connect/token"
        ))
        .form(&[
            ("grant_type", "password"),
            ("client_id", "admin-cli"),
            ("username", admin_username),
            ("password", admin_password),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    login
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(KeycloakTestError::Login("admin login has no access token"))
}

async fn admin_token_when_ready(
    http: &reqwest::Client,
    base_url: &str,
    admin_username: &str,
    admin_password: &str,
) -> Result<String, KeycloakTestError> {
    admin_token_within(
        http,
        base_url,
        admin_username,
        admin_password,
        READINESS_TIMEOUT,
    )
    .await
}

async fn admin_token_within(
    http: &reqwest::Client,
    base_url: &str,
    admin_username: &str,
    admin_password: &str,
    readiness: Duration,
) -> Result<String, KeycloakTestError> {
    let deadline = Instant::now() + readiness;
    loop {
        match request_admin_token(http, base_url, admin_username, admin_password).await {
            Ok(token) => return Ok(token),
            Err(KeycloakTestError::Http(error)) if is_retryable_startup_error(&error) => {
                if Instant::now() >= deadline {
                    return Err(KeycloakTestError::Http(error));
                }
                tokio::time::sleep(READINESS_POLL_INTERVAL).await;
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_retryable_startup_error(error: &reqwest::Error) -> bool {
    if error.is_connect() || error.is_timeout() {
        return true;
    }
    matches!(
        error.status(),
        Some(
            StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT
                | StatusCode::NOT_FOUND
        )
    )
}

async fn delete_realm(
    base_url: &str,
    realm: &str,
    admin_username: &str,
    admin_password: &str,
) -> Result<(), KeycloakTestError> {
    let http = crate::test_http_client().timeout(DROP_TIMEOUT).build()?;
    let token = request_admin_token(&http, base_url, admin_username, admin_password).await?;
    let _ = http
        .delete(format!("{base_url}/admin/realms/{realm}"))
        .bearer_auth(&token)
        .send()
        .await;
    Ok(())
}

fn normalize_base_url(base_url: &str) -> Result<String, KeycloakTestError> {
    let trimmed = base_url.trim_end_matches('/');
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| KeycloakTestError::InvalidUrl)?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(KeycloakTestError::InvalidUrl);
    }
    Ok(trimmed.to_owned())
}

fn rewrite_realm_json(realm_json: &[u8], unique_realm: &str) -> Result<Value, KeycloakTestError> {
    let mut payload: Value = serde_json::from_slice(realm_json)
        .map_err(|error| KeycloakTestError::InvalidRealm(error.to_string()))?;
    let Some(object) = payload.as_object_mut() else {
        return Err(KeycloakTestError::InvalidRealm(
            "realm export must be a JSON object".to_owned(),
        ));
    };
    object.insert("realm".to_owned(), Value::String(unique_realm.to_owned()));
    if object.contains_key("id") {
        object.insert("id".to_owned(), Value::String(unique_realm.to_owned()));
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::{delete, post},
    };
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Default)]
    struct MockKeycloak {
        created: Mutex<Vec<Value>>,
        deleted: Mutex<Vec<String>>,
        reject_admin: bool,
    }

    async fn mock_token(State(state): State<Arc<MockKeycloak>>) -> (StatusCode, Json<Value>) {
        if state.reject_admin {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "invalid_grant"})),
            );
        }
        (
            StatusCode::OK,
            Json(json!({"access_token": "mock-admin-token"})),
        )
    }

    async fn mock_create_realm(
        State(state): State<Arc<MockKeycloak>>,
        Json(body): Json<Value>,
    ) -> StatusCode {
        state.created.lock().expect("lock").push(body);
        StatusCode::CREATED
    }

    async fn mock_delete_realm(
        State(state): State<Arc<MockKeycloak>>,
        Path(realm): Path<String>,
    ) -> StatusCode {
        state.deleted.lock().expect("lock").push(realm);
        StatusCode::NO_CONTENT
    }

    async fn start_mock_keycloak(
        reject_admin: bool,
    ) -> Result<(String, Arc<MockKeycloak>), std::io::Error> {
        let state = Arc::new(MockKeycloak {
            reject_admin,
            ..MockKeycloak::default()
        });
        let router = Router::new()
            .route(
                "/realms/master/protocol/openid-connect/token",
                post(mock_token),
            )
            .route("/admin/realms", post(mock_create_realm))
            .route("/admin/realms/{realm}", delete(mock_delete_realm))
            .with_state(Arc::clone(&state));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok((base_url, state))
    }

    #[test]
    fn rewrites_realm_name_and_id_while_preserving_clients() -> Result<(), KeycloakTestError> {
        let export = serde_json::to_vec(&json!({
            "id": "original",
            "realm": "original",
            "enabled": true,
            "clients": [{"clientId": "web"}]
        }))
        .expect("json");
        let rewritten = rewrite_realm_json(&export, "baukit-test-123")?;
        assert_eq!(rewritten["realm"], "baukit-test-123");
        assert_eq!(rewritten["id"], "baukit-test-123");
        assert_eq!(rewritten["clients"][0]["clientId"], "web");
        Ok(())
    }

    #[test]
    fn rejects_non_object_or_malformed_realm_json() {
        for bad in [
            b"not-json".as_slice(),
            b"[]".as_slice(),
            b"\"str\"".as_slice(),
        ] {
            assert!(matches!(
                rewrite_realm_json(bad, "baukit-test-1"),
                Err(KeycloakTestError::InvalidRealm(_))
            ));
        }
    }

    #[test]
    fn rejects_invalid_base_urls() {
        for bad in ["", "not a url", "ftp://127.0.0.1:8080", "http://"] {
            assert!(
                matches!(normalize_base_url(bad), Err(KeycloakTestError::InvalidUrl)),
                "accepted {bad:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn creates_unique_realm_and_deletes_it_on_drop() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base_url, state) = start_mock_keycloak(false).await?;
        let export = serde_json::to_vec(&json!({"realm": "acme", "enabled": true}))?;
        let first = SharedKeycloakRealm::create(&base_url, "admin", "secret-pw", &export).await?;
        let second = SharedKeycloakRealm::create(&base_url, "admin", "secret-pw", &export).await?;
        assert_ne!(first.realm(), second.realm());
        assert!(first.realm().starts_with("baukit-test-"));
        let debug = format!("{first:?}");
        assert!(!debug.contains("secret-pw"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");

        let first_realm = first.realm().to_owned();
        drop(first);
        let deleted = state.deleted.lock().expect("lock").clone();
        assert_eq!(deleted, vec![first_realm]);
        drop(second);
        assert_eq!(state.deleted.lock().expect("lock").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn unauthorized_admin_fails_fast_without_waiting()
    -> Result<(), Box<dyn std::error::Error>> {
        let (base_url, _) = start_mock_keycloak(true).await?;
        let export = serde_json::to_vec(&json!({"realm": "acme", "enabled": true}))?;
        let started = Instant::now();
        let error = SharedKeycloakRealm::create(&base_url, "admin", "wrong", &export)
            .await
            .expect_err("wrong admin credentials must fail");
        assert!(matches!(error, KeycloakTestError::Http(_)));
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }
}
