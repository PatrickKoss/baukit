use std::{error::Error, net::SocketAddr};

use axum::http::{Method, StatusCode};

use super::support::{self, Quota};
{% if context.auth_enabled %}use crate::support::sessions;
{% endif %}
#[tokio::test]
async fn a_nul_character_in_the_url_is_a_documented_400() -> Result<(), Box<dyn Error>> {
{% if context.auth_enabled %}    let composed = support::compose(&Quota::GENEROUS, None).await?;
    let authorization = format!("Bearer {}", sessions::token(&composed.issuer, "nul-user")?);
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
{% if context.auth_enabled %}    let composed = support::compose(&Quota::ONE, None).await?;
    let authorization = format!("Bearer {}", sessions::token(&composed.issuer, "nul-user")?);
    let authorization = Some(authorization.as_str());
{% else %}    let composed = support::compose(&Quota::ONE)?;
    let authorization = None;
{% endif %}    let client: SocketAddr = "10.10.0.2:40000".parse()?;
    for status in [StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS] {
        let url = "/items?note=a%00b";
        let request = support::request(Method::GET, url, client, authorization, Vec::new())?;
        let reply = support::send(&composed.api.router, request).await?;
        assert_eq!(reply.status, status);
    }
    Ok(())
}
