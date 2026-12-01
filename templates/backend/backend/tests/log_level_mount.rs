use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr},
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use baukit_config::Secret;
use baukit_ops::log_level::LOG_LEVEL_PATH;
use baukit_telemetry::{LogLevelControl, ReloadableFilter};
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::LOG_LEVEL_REQUESTS_PER_PERIOD;
use {{ context.app_crate }}_bin::mount_log_level_route;

const TOKEN: &str = "expected-admin-token";
const CLIENT_PORT: u16 = 40_001;

fn operations(
    admin_token: Option<&Secret<String>>,
) -> Result<(Router, ReloadableFilter), Box<dyn Error>> {
    let (filter, control) = LogLevelControl::reloadable("info")?;
    let router = mount_log_level_route(Router::new(), control, admin_token)?;
    Ok((router, filter))
}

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
