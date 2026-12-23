#![cfg(test)]
#![cfg(feature = "keycloak")]

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use baukit_auth::client_auth::ClientAuth;
use baukit_config::{LiveSecret, Secret};
use baukit_erasure::{
    IdentityAccountDeleter, IdentityDeletionError, KeycloakAccountDeleter, KeycloakDeletionConfig,
};
use serde_json::json;
use std::{
    collections::VecDeque,
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};

#[derive(Default)]
struct Provider {
    expires_in: Option<u64>,
    token_statuses: Mutex<VecDeque<StatusCode>>,
    delete_statuses: Mutex<VecDeque<StatusCode>>,
    token_calls: AtomicUsize,
    block_token: bool,
    token_started: tokio::sync::Notify,
    release_token: tokio::sync::Notify,
    delete_calls: AtomicUsize,
}

struct Server {
    base: String,
    task: JoinHandle<std::io::Result<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn token(State(provider): State<Arc<Provider>>) -> (StatusCode, Json<serde_json::Value>) {
    provider.token_calls.fetch_add(1, Ordering::SeqCst);
    provider.token_started.notify_one();
    if provider.block_token {
        provider.release_token.notified().await;
    }
    let status = provider
        .token_statuses
        .lock()
        .await
        .pop_front()
        .unwrap_or(StatusCode::OK);
    (
        status,
        Json(
            json!({"access_token": "test-token", "expires_in": provider.expires_in.unwrap_or(3600)}),
        ),
    )
}

async fn delete(State(provider): State<Arc<Provider>>) -> (StatusCode, String) {
    provider.delete_calls.fetch_add(1, Ordering::SeqCst);
    let status = provider
        .delete_statuses
        .lock()
        .await
        .pop_front()
        .expect("scripted deletion response");
    let body = if status == StatusCode::NOT_FOUND {
        json!({"error": "User not found"}).to_string()
    } else {
        String::new()
    };
    (status, body)
}

async fn server(provider: Arc<Provider>) -> Result<Server, Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/realms/test/protocol/openid-connect/token", post(token))
        .route(
            "/admin/realms/test/users/subject",
            axum::routing::delete(delete),
        )
        .with_state(provider);
    Ok(Server {
        base,
        task: tokio::spawn(async move { axum::serve(listener, router).await }),
    })
}

fn adapter(server: &Server) -> Result<KeycloakAccountDeleter, IdentityDeletionError> {
    KeycloakAccountDeleter::new(KeycloakDeletionConfig {
        base_url: server.base.clone(),
        realm: "test".into(),
        client_id: "backend".into(),
        client_auth: ClientAuth::ClientSecretPost {
            client_secret: LiveSecret::fixed(Secret::new("test-secret".into())),
        },
        allow_local_http: true,
    })
}

#[tokio::test]
async fn deletion_classifies_provider_responses_and_caches_the_token() -> Result<(), Box<dyn Error>>
{
    let cases = [
        (StatusCode::NO_CONTENT, Ok(())),
        (StatusCode::NOT_FOUND, Ok(())),
        (
            StatusCode::BAD_REQUEST,
            Err(IdentityDeletionError::Permanent),
        ),
        (StatusCode::FORBIDDEN, Err(IdentityDeletionError::Permanent)),
        (
            StatusCode::TOO_MANY_REQUESTS,
            Err(IdentityDeletionError::Retryable),
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Err(IdentityDeletionError::Retryable),
        ),
        (StatusCode::FOUND, Err(IdentityDeletionError::Permanent)),
    ];
    let provider = Arc::new(Provider::default());
    provider
        .delete_statuses
        .lock()
        .await
        .extend(cases.iter().map(|(status, _)| *status));
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    for (_, expected) in cases {
        assert_eq!(adapter.delete_account("subject").await, expected);
    }
    assert_eq!(provider.token_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), cases.len());
    Ok(())
}

#[tokio::test]
async fn a_token_that_claims_to_last_forever_still_deletes_the_account()
-> Result<(), Box<dyn Error>> {
    let provider = Arc::new(Provider {
        expires_in: Some(u64::MAX),
        ..Provider::default()
    });
    provider
        .delete_statuses
        .lock()
        .await
        .extend([StatusCode::NO_CONTENT; 2]);
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    for _ in 0..2 {
        assert_eq!(adapter.delete_account("subject").await, Ok(()));
    }
    assert_eq!(provider.token_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn unauthorized_deletion_refreshes_the_cached_token_on_the_next_attempt()
-> Result<(), Box<dyn Error>> {
    let provider = Arc::new(Provider::default());
    provider
        .delete_statuses
        .lock()
        .await
        .extend([StatusCode::UNAUTHORIZED, StatusCode::NO_CONTENT]);
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    assert_eq!(
        adapter.delete_account("subject").await,
        Err(IdentityDeletionError::Retryable)
    );
    adapter.delete_account("subject").await?;
    assert_eq!(provider.token_calls.load(Ordering::SeqCst), 2);
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn failed_token_grant_is_retryable_and_does_not_delete() -> Result<(), Box<dyn Error>> {
    let provider = Arc::new(Provider::default());
    provider
        .token_statuses
        .lock()
        .await
        .push_back(StatusCode::BAD_REQUEST);
    provider
        .delete_statuses
        .lock()
        .await
        .push_back(StatusCode::NO_CONTENT);
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    assert_eq!(
        adapter.delete_account("subject").await,
        Err(IdentityDeletionError::Retryable)
    );
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 0);
    adapter.delete_account("subject").await?;
    assert_eq!(provider.token_calls.load(Ordering::SeqCst), 2);
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn whole_call_timeout_cancels_token_acquisition_before_deletion() -> Result<(), Box<dyn Error>>
{
    let provider = Arc::new(Provider {
        block_token: true,
        ..Provider::default()
    });
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    let mut attempt = tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            adapter.delete_account("subject"),
        )
        .await
    });
    let result = tokio::select! {
        () = provider.token_started.notified() => attempt.await?,
        result = &mut attempt => panic!("attempt ended before token acquisition: {result:?}"),
    };
    assert!(result.is_err());
    assert_eq!(provider.token_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 0);
    provider.release_token.notify_one();
    Ok(())
}

async fn unavailable_delete(State(provider): State<Arc<Provider>>) -> impl IntoResponse {
    provider.delete_calls.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "60")],
    )
}

#[tokio::test]
async fn an_open_circuit_fails_fast_as_unavailable_without_calling_keycloak()
-> Result<(), Box<dyn Error>> {
    let provider = Arc::new(Provider::default());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/realms/test/protocol/openid-connect/token", post(token))
        .route(
            "/admin/realms/test/users/subject",
            axum::routing::delete(unavailable_delete),
        )
        .with_state(Arc::clone(&provider));
    let server = Server {
        base,
        task: tokio::spawn(async move { axum::serve(listener, router).await }),
    };
    let adapter = adapter(&server)?;
    assert_eq!(
        adapter.delete_account("subject").await,
        Err(IdentityDeletionError::Retryable)
    );
    let started = std::time::Instant::now();
    let Err(IdentityDeletionError::Unavailable { retry_after }) =
        adapter.delete_account("subject").await
    else {
        panic!("the Retry-After hold must open the keycloak-admin circuit");
    };
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    assert!(retry_after > std::time::Duration::from_secs(50));
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn unexplained_not_found_and_failed_probe_never_count_as_deleted()
-> Result<(), Box<dyn Error>> {
    let provider = Arc::new(Provider::default());
    let server = server(Arc::clone(&provider)).await?;
    let adapter = adapter(&server)?;
    assert_eq!(
        adapter.delete_account("unrouted-subject").await,
        Err(IdentityDeletionError::Permanent)
    );
    assert!(adapter.probe().await.is_err());
    assert_eq!(provider.delete_calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn the_probe_fails_when_keycloak_does_not_list_the_client_auth_method()
-> Result<(), Box<dyn Error>> {
    for (methods, expected) in [
        (json!(["client_secret_basic", "client_secret_post"]), Ok(())),
        (
            json!(["client_secret_basic"]),
            Err(IdentityDeletionError::Permanent),
        ),
    ] {
        let provider = Arc::new(Provider::default());
        let document = json!({"token_endpoint_auth_methods_supported": methods});
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let router = Router::new()
            .route("/realms/test/protocol/openid-connect/token", post(token))
            .route(
                "/realms/test/.well-known/openid-configuration",
                get(move || async move { Json(document) }),
            )
            .with_state(Arc::clone(&provider));
        let server = Server {
            base,
            task: tokio::spawn(async move { axum::serve(listener, router).await }),
        };
        assert_eq!(adapter(&server)?.probe().await, expected);
        assert_eq!(
            provider.token_calls.load(Ordering::SeqCst),
            usize::from(expected.is_ok())
        );
    }
    Ok(())
}
