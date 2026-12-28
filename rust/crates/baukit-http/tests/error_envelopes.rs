//! Pins the JSON error envelope clients parse, for every public `ApiError` constructor and for
//! the rejections `finalize` and the extractors produce. A changed code, message, detail or
//! status shows up as a snapshot diff.

use std::{collections::BTreeMap, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{
        HeaderValue, Method, Request, header::CONTENT_TYPE, header::RETRY_AFTER,
        header::WWW_AUTHENTICATE,
    },
    response::IntoResponse,
    routing::get,
};
use baukit_http::{ApiError, ApiJson, HttpOptions, finalize};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const BODY_LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
struct Item {
    name: String,
}

#[derive(Debug, thiserror::Error)]
#[error("connection refused")]
struct AdapterError;

#[derive(Serialize)]
struct Envelope {
    case: &'static str,
    status: u16,
    retry_after: Option<String>,
    body: Value,
}

fn constructors() -> Vec<(&'static str, ApiError)> {
    vec![
        (
            "bad_request",
            ApiError::bad_request("The cursor is invalid"),
        ),
        (
            "validation",
            ApiError::validation(BTreeMap::from([("limit".to_owned(), json!("too large"))])),
        ),
        (
            "validation_field",
            ApiError::validation_field("name", "must not be empty"),
        ),
        (
            "validation_fields",
            ApiError::validation_fields([
                ("name", "must not be empty"),
                ("age", "must be positive"),
            ]),
        ),
        ("unauthorized", ApiError::unauthorized("The token expired")),
        ("unauthenticated", ApiError::unauthenticated()),
        (
            "forbidden",
            ApiError::forbidden("The item belongs to someone else"),
        ),
        ("permission_denied", ApiError::permission_denied()),
        ("not_found", ApiError::not_found("The item does not exist")),
        ("conflict", ApiError::conflict("The item changed")),
        ("method_not_allowed", ApiError::method_not_allowed()),
        (
            "rate_limited",
            ApiError::rate_limited(Duration::from_secs(45)),
        ),
        (
            "unavailable",
            ApiError::unavailable(Duration::from_secs(30)),
        ),
        ("internal", ApiError::internal(AdapterError)),
        (
            "custom_with_details",
            ApiError::new(
                axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                "item_locked",
                "The item is locked",
            )
            .with_details(BTreeMap::from([("until".to_owned(), json!("tomorrow"))])),
        ),
    ]
}

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

async fn envelope(case: &'static str, response: axum::response::Response) -> TestResult<Envelope> {
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), BODY_LIMIT).await?;
    Ok(Envelope {
        case,
        status,
        retry_after,
        body: serde_json::from_slice(&bytes)?,
    })
}

fn routed_requests() -> Result<Vec<(&'static str, Request<Body>)>, axum::http::Error> {
    let json_post = |body: &'static str| {
        Request::builder()
            .method(Method::POST)
            .uri("/items")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body))
    };
    Ok(vec![
        (
            "route_not_found",
            Request::builder().uri("/missing").body(Body::empty())?,
        ),
        (
            "route_method_not_allowed",
            Request::builder()
                .method(Method::DELETE)
                .uri("/items")
                .body(Body::empty())?,
        ),
        ("json_syntax", json_post("{not json")?),
        ("json_data_shape", json_post(r#"{"title":"x"}"#)?),
        (
            "json_content_type",
            Request::builder()
                .method(Method::POST)
                .uri("/items")
                .header(CONTENT_TYPE, "text/plain")
                .body(Body::from("name"))?,
        ),
    ])
}

#[tokio::test]
async fn error_envelopes_match_the_snapshot() -> TestResult<()> {
    let mut envelopes = Vec::new();
    for (case, error) in constructors() {
        envelopes.push(envelope(case, error.into_response()).await?);
    }
    let app = finalize(
        Router::new().route(
            "/items",
            get(|| async { "items" }).post(|ApiJson(item): ApiJson<Item>| async move { item.name }),
        ),
        HttpOptions::default(),
    );
    for (case, request) in routed_requests()? {
        let response = app.clone().oneshot(request).await?;
        envelopes.push(envelope(case, response).await?);
    }
    insta::with_settings!({ prepend_module_to_snapshot => false }, {
        insta::assert_yaml_snapshot!(
            "error_envelopes__error_envelopes_match_the_snapshot",
            envelopes,
            {
                "[].body.error.requestId" => "[request-id]",
            }
        );
    });
    Ok(())
}

#[test]
fn a_401_asks_for_a_bearer_token_unless_the_route_names_another_challenge() {
    let challenges = |error: ApiError| {
        let response = error.into_response();
        let values = response.headers().get_all(WWW_AUTHENTICATE);
        values.iter().cloned().collect::<Vec<_>>()
    };
    let basic = HeaderValue::from_static("Basic realm=\"orders\"");
    for error in [ApiError::unauthenticated, || {
        ApiError::unauthorized("The token expired")
    }] {
        assert_eq!(challenges(error()), ["Bearer"]);
        let replaced = error().with_header(WWW_AUTHENTICATE, basic.clone());
        assert_eq!(challenges(replaced), [&basic]);
    }
    assert!(challenges(ApiError::permission_denied()).is_empty());
}
