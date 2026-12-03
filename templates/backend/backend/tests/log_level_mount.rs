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
{% endif %}use baukit_config::Secret;
use baukit_ops::log_level::LOG_LEVEL_PATH;
use baukit_telemetry::{LogLevelControl, ReloadableFilter};
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::LOG_LEVEL_REQUESTS_PER_PERIOD;
use {{ context.app_crate }}_bin::mount_log_level_route;

const TOKEN: &str = "expected-admin-token";
const CLIENT_PORT: u16 = 40_001;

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
    admin_token: Option<&Secret<String>>,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    audited_operations(admin_token, AuditSink::default())
}

fn audited_operations(
    admin_token: Option<&Secret<String>>,
    audit: AuditSink,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    let (filter, control) = LogLevelControl::reloadable("info")?;
    let router = mount_log_level_route(Router::new(), control, admin_token, audit)?;
    Ok((router, filter))
}
{% else %}fn operations(
    admin_token: Option<&Secret<String>>,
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
    let token = Secret::new(TOKEN.to_owned());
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
    let token = Secret::new(TOKEN.to_owned());
    let (limited, _filter) = operations(Some(&token))?;
    for _ in 0..LOG_LEVEL_REQUESTS_PER_PERIOD {
        let response = limited.clone().oneshot(log_level_request(TOKEN)?).await?;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = limited.oneshot(log_level_request(TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}
{% if context.auth_enabled %}
#[tokio::test]
async fn a_log_level_change_records_one_config_changed_event() -> Result<(), Box<dyn Error>> {
    let token = Secret::new(TOKEN.to_owned());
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
    let token = Secret::new(TOKEN.to_owned());
    let (router, filter) = audited_operations(Some(&token), AuditSink::failing())?;
    let response = router.oneshot(log_level_request(TOKEN)?).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(filter.handle().with_current(ToString::to_string)?, "info");
    Ok(())
}
{% endif %}