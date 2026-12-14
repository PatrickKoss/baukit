use std::{error::Error, net::SocketAddr};

use axum::http::{Method, StatusCode};

use super::support::{self, Quota};

#[tokio::test]
async fn a_nul_character_in_the_url_is_a_documented_400() -> Result<(), Box<dyn Error>> {
{% if context.auth_enabled %}    let composed = support::compose(&Quota::GENEROUS, None).await?;
    let lifetime = std::time::Duration::from_secs(60);
    let claims = composed
        .issuer
        .claims("nul-user", support::AUDIENCE, lifetime)?;
    let authorization = format!("Bearer {}", composed.issuer.mint(&claims)?);
    let authorization = Some(authorization.as_str());
{% else %}    let composed = support::compose(&Quota::GENEROUS)?;
    let authorization = None;
{% endif %}    let client: SocketAddr = "10.10.0.1:40000".parse()?;
    for (method, url, authorization, status) in [
        (
            Method::GET,
            "/items?note=a%00b",
            authorization,
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::GET,
            "/items/a%00b",
            authorization,
            StatusCode::BAD_REQUEST,
        ),
{% if context.platform %}        (
            Method::POST,
            "/platform/inbound?note=a%00b",
            None,
            StatusCode::UNAUTHORIZED,
        ),
{% endif %}    ] {
        let request = support::request(method, url, client, authorization, Vec::new())?;
        let reply = support::send(&composed.api.router, request).await?;
        assert_eq!(reply.status, status, "{url}");
    }
    Ok(())
}

#[tokio::test]
async fn refused_urls_count_against_the_rate_limit() -> Result<(), Box<dyn Error>> {
    let composed = support::compose(&Quota::ONE{% if context.auth_enabled %}, None).await{% else %}){% endif %}?;
    let client: SocketAddr = "10.10.0.2:40000".parse()?;
    for status in [StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS] {
        let request = support::request(Method::GET, "/items?note=a%00b", client, None, Vec::new())?;
        let reply = support::send(&composed.api.router, request).await?;
        assert_eq!(reply.status, status);
    }
    Ok(())
}
