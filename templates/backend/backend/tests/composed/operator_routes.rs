use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use axum::{
    Router,
    http::{Method, StatusCode},
};
{% if context.worker %}use baukit_ops::jobs_admin::REQUEUE_PATH;
{% endif %}{% if context.auth_enabled %}use baukit_ops::keys_admin::ROTATE_KEYS_PATH;
{% endif %}use baukit_ops::log_level::LOG_LEVEL_PATH;

use crate::support::{self, Quota};

const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40_000);

async fn assert_absent(api: &Router, method: Method, path: &str) -> Result<(), Box<dyn Error>> {
    let request = support::request(method, path, PEER, Some("Bearer any-token"), Vec::new())?;
    let reply = support::send(api, request).await?;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    Ok(())
}

#[tokio::test]
async fn the_public_api_serves_no_operator_route() -> Result<(), Box<dyn Error>> {
    let composed = support::compose(&Quota::GENEROUS{% if context.auth_enabled %}, None).await{% else %}){% endif %}?;
    let api = &composed.api.router;
    assert_absent(api, Method::PUT, LOG_LEVEL_PATH).await?;
{% if context.auth_enabled %}    assert_absent(api, Method::POST, ROTATE_KEYS_PATH).await?;
{% endif %}{% if context.worker %}    assert_absent(api, Method::POST, REQUEUE_PATH).await?;
{% endif %}    Ok(())
}
