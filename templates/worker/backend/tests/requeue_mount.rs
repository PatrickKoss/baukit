use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use baukit_config::{Environment, LiveSecret, Secret};
use baukit_jobs::StoreError;
use baukit_ops::jobs_admin::{FailedJobRequeue, REQUEUE_PATH};
use baukit_runtime::{ShutdownToken, TaskSupervisor};
use tower::ServiceExt as _;
use uuid::Uuid;

use {{ context.app_crate }}_bin::REQUEUE_REQUESTS_PER_PERIOD;
use {{ context.app_crate }}_bin::mount_requeue_route;
use {{ context.app_crate }}_bin::spawn_secret_reload;
use {{ context.app_crate }}_bin::{ProductConfig, config_loader};

const JOB_TYPES: &[&str] = &["test.requeue"];
const CLIENT_PORT: u16 = 40_000;
const TOKEN_FILE: &str = "{{ context.app_env }}__WORKER__ADMIN_TOKEN";
const AFTER_ONE_POLL: std::time::Duration = std::time::Duration::from_secs(15);

struct NoRequeue;

impl FailedJobRequeue for NoRequeue {
    async fn requeue_failed<'a>(
        &'a self,
        _job_type: &'a str,
        _ids: &'a [Uuid],
    ) -> Result<Vec<Uuid>, StoreError> {
        Ok(Vec::new())
    }
}

fn operations(admin_token: Option<&LiveSecret>) -> Result<Router, Box<dyn Error>> {
    Ok(mount_requeue_route(
        Router::new(),
        Arc::new(NoRequeue),
        JOB_TYPES,
        admin_token,
    )?)
}

fn requeue_request(token: &str) -> Result<Request<Body>, axum::http::Error> {
    let mut request = Request::post(REQUEUE_PATH)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"jobType":"test.requeue","ids":["0190a5c4-0000-7000-8000-000000000000"]}"#,
        ))?;
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            CLIENT_PORT,
        ))));
    Ok(request)
}

#[tokio::test]
async fn the_requeue_route_is_absent_without_an_admin_token() -> Result<(), Box<dyn Error>> {
    let response = operations(None)?
        .oneshot(requeue_request("anything")?)
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn the_requeue_route_rejects_a_wrong_token() -> Result<(), Box<dyn Error>> {
    let token = LiveSecret::fixed(Secret::new("expected-admin-token".to_owned()));
    let response = operations(Some(&token))?
        .oneshot(requeue_request("wrong-admin-token")?)
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn the_requeue_route_accepts_the_configured_token() -> Result<(), Box<dyn Error>> {
    let token = LiveSecret::fixed(Secret::new("expected-admin-token".to_owned()));
    let response = operations(Some(&token))?
        .oneshot(requeue_request("expected-admin-token")?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn the_requeue_route_answers_429_once_the_ip_quota_is_used_up() -> Result<(), Box<dyn Error>>
{
    let token = LiveSecret::fixed(Secret::new("expected-admin-token".to_owned()));
    let limited = operations(Some(&token))?;
    for _ in 0..REQUEUE_REQUESTS_PER_PERIOD {
        let response = limited
            .clone()
            .oneshot(requeue_request("expected-admin-token")?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = limited
        .oneshot(requeue_request("expected-admin-token")?)
        .await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let response = operations(None)?
        .oneshot(requeue_request("expected-admin-token")?)
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotated_worker_token_works_without_a_restart() -> Result<(), Box<dyn Error>> {
    let secrets_dir = tempfile::tempdir()?;
    let token_file = secrets_dir.path().join(TOKEN_FILE);
    std::fs::write(&token_file, "old-admin-token")?;
{% if context.auth_clerk %}    let issuer = "https://identity.example.com";
    let issuer_file = "{{ context.app_env }}__AUTH__ISSUER";
    std::fs::write(secrets_dir.path().join(issuer_file), issuer)?;
{% elif context.auth_workos %}    let client_id_file = "{{ context.app_env }}__AUTH__CLIENT_ID";
    std::fs::write(secrets_dir.path().join(client_id_file), "config-test")?;
{% endif %}    let (config, secrets) = config_loader(Environment::Local)?
        .without_local_file()
        .without_dotenv()
        .secrets_dir(secrets_dir.path())
        .load_reloadable::<ProductConfig>()?;
    let shutdown = ShutdownToken::new(std::time::Duration::from_secs(1));
    let mut tasks = TaskSupervisor::new(shutdown.clone());
    spawn_secret_reload(&mut tasks, secrets, &shutdown);
    let router = operations(config.product.worker.admin_token.as_ref())?;
    assert_eq!(status(&router, "old-admin-token").await?, StatusCode::OK);

    std::fs::write(&token_file, "new-admin-token")?;
    tokio::time::sleep(AFTER_ONE_POLL).await;

    assert_eq!(status(&router, "new-admin-token").await?, StatusCode::OK);
    assert_eq!(
        status(&router, "old-admin-token").await?,
        StatusCode::UNAUTHORIZED
    );
    shutdown.trigger();
    tasks.join().await?;
    Ok(())
}

async fn status(router: &Router, token: &str) -> Result<StatusCode, Box<dyn Error>> {
    let response = router.clone().oneshot(requeue_request(token)?).await?;
    Ok(response.status())
}
