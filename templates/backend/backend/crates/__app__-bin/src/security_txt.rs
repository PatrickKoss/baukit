use axum::{Router, http::header, routing::get};

/// RFC 9116 location of the security contact file.
pub const SECURITY_TXT_ROUTE: &str = "/.well-known/security.txt";
const SECURITY_TXT: &str = include_str!("security.txt");
const TEXT_PLAIN: &str = "text/plain; charset=utf-8";

/// Serves `security.txt` on the API origin. Callers merge it behind `rate_limited`.
pub fn security_txt_router() -> Router {
    Router::new().route(
        SECURITY_TXT_ROUTE,
        get(|| async { ([(header::CONTENT_TYPE, TEXT_PLAIN)], SECURITY_TXT) }),
    )
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn serves_the_file_as_utf8_text() -> Result<(), Box<dyn std::error::Error>> {
        let response = security_txt_router()
            .oneshot(Request::get(SECURITY_TXT_ROUTE).body(Body::empty())?)
            .await?;
        assert!(response.status().is_success());
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&header::HeaderValue::from_static(TEXT_PLAIN))
        );
        let body = axum::body::to_bytes(response.into_body(), SECURITY_TXT.len()).await?;
        assert_eq!(body, SECURITY_TXT.as_bytes());
        Ok(())
    }
}
