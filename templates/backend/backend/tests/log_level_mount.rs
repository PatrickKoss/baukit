use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
{% if context.auth_enabled %}    sync::{Arc, Mutex, PoisonError},
{% endif %}};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
{% if context.auth_enabled %}use baukit_audit::{AuditAction, AuditError, AuditEvents};
{% endif %}use baukit_config::{Environment, LiveSecret, Secret};
use baukit_ops::log_level::LOG_LEVEL_PATH;
use baukit_runtime::{ShutdownToken, TaskSupervisor};
use baukit_telemetry::{LogLevelControl, ReloadableFilter};
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::LOG_LEVEL_REQUESTS_PER_PERIOD;
use {{ context.app_crate }}_bin::mount_log_level_route;
use {{ context.app_crate }}_bin::spawn_secret_reload;
use {{ context.app_crate }}_bin::{ProductConfig, config_loader};

const TOKEN: &str = "expected-admin-token";
const CLIENT_PORT: u16 = 40_001;
const TOKEN_FILE: &str = "{{ context.app_env }}__OPS__ADMIN_TOKEN";
const AFTER_ONE_POLL: std::time::Duration = std::time::Duration::from_secs(15);

{% if context.auth_enabled %}/// Keeps the event type of every recorded action, or fails every record.
#[derive(Clone, Default)]
struct AuditSink {
    events: Arc<Mutex<Vec<&'static str>>>,
    failing: bool,
}

impl AuditSink {
    fn failing() -> Self {
        Self {
            failing: true,
            ..Self::default()
        }
    }

    fn events(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl AuditEvents for AuditSink {
    async fn record(
        &self,
        action: AuditAction<'_>,
        _at: jiff::Timestamp,
    ) -> Result<(), AuditError> {
        if self.failing {
            return Err(AuditError::Store(Box::new(std::io::Error::other(
                "audit store is down",
            ))));
        }
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(action.event_type());
        Ok(())
    }
}

fn operations(
    admin_token: Option<&LiveSecret>,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    audited_operations(admin_token, AuditSink::default())
}

fn audited_operations(
    admin_token: Option<&LiveSecret>,
    audit: AuditSink,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    let (filter, control) = LogLevelControl::reloadable("info")?;
    let router = mount_log_level_route(Router::new(), control, admin_token, audit)?;
    Ok((router, filter))
}
{% else %}fn operations(
    admin_token: Option<&LiveSecret>,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    let (filter, control) = LogLevelControl::reloadable("info")?;
    let router = mount_log_level_route(Router::new(), control, admin_token)?;
    Ok((router, filter))
}
{% endif %}
fn log_level_request(token: &str) -> Result<Request<Body>, axum::http::Error> {
    let mut request = Request::put(LOG_LEVEL_PATH)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"filter":"tower_http=debug","ttlSeconds":1}"#,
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
async fn the_log_level_route_is_absent_without_an_admin_token() -> Result<(), Box<dyn Error>> {
    let (router, _filter) = operations(None)?;
    let response = router.oneshot(log_level_request("anything")?).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn the_log_level_route_rejects_a_wrong_token() -> Result<(), Box<dyn Error>> {
    let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
    let (router, _filter) = operations(Some(&token))?;
    let response = router
        .oneshot(log_level_request("wrong-admin-token")?)
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn the_log_level_route_answers_429_once_the_ip_quota_is_used_up() -> Result<(), Box<dyn Error>>
{
    let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
    let (limited, _filter) = operations(Some(&token))?;
    for _ in 0..LOG_LEVEL_REQUESTS_PER_PERIOD {
        let response = limited.clone().oneshot(log_level_request(TOKEN)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = limited.oneshot(log_level_request(TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotated_admin_token_works_without_a_restart() -> Result<(), Box<dyn Error>> {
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
    let (router, _filter) = operations(config.ops.admin_token.as_ref())?;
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
    let response = router.clone().oneshot(log_level_request(token)?).await?;
    Ok(response.status())
}
{% if context.auth_enabled %}
#[tokio::test]
async fn a_log_level_change_records_one_config_changed_event() -> Result<(), Box<dyn Error>> {
    let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
    let audit = AuditSink::default();
    let (router, filter) = audited_operations(Some(&token), audit.clone())?;
    let response = router.oneshot(log_level_request(TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(audit.events(), vec!["config_changed"]);
    let raised = filter.handle().with_current(ToString::to_string)?;
    assert!(raised.contains("tower_http=debug"), "{raised}");
    Ok(())
}

#[tokio::test]
async fn a_failing_audit_log_answers_503_and_keeps_the_level() -> Result<(), Box<dyn Error>> {
    let token = LiveSecret::fixed(Secret::new(TOKEN.to_owned()));
    let (router, filter) = audited_operations(Some(&token), AuditSink::failing())?;
    let response = router.oneshot(log_level_request(TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(filter.handle().with_current(ToString::to_string)?, "info");
    Ok(())
}
{% endif %}