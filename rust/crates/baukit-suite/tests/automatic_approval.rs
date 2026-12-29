//! The server stores no code for an approval nobody clicked when the hint names another account.

use std::{net::SocketAddr, time::Duration};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use baukit_suite::services::SuiteUser;
use baukit_test::RefusingPort;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::{database_failure::router, system_scope::InSystemScope as _};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE: &str = include_str!("../../../../fixtures/suite-events/v1/link-protocol.json");

/// The database is unreachable, so `503` means that the server went on to store the code.
#[tokio::test]
async fn an_approval_nobody_clicked_reaches_the_store_only_for_the_account_in_the_hint()
-> TestResult {
    let down = RefusingPort::new()?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy(&format!("postgres://suite:suite@{}/suite", down.address()))?;
    let router = router("beta", "alpha", pool)?;
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = ["payloads", "errors"]
        .into_iter()
        .filter_map(|group| fixture[group].as_array())
        .flatten()
        .filter(|case| case["operation"] == "authorize");
    let mut answers = Vec::new();
    for case in cases {
        let mut request = Request::post("/suite/authorizations")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(case["request"].to_string()))?;
        let extensions = request.extensions_mut();
        extensions.insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
        extensions.insert(SuiteUser {
            id: Uuid::nil(),
            suite_subject: case["context"]["suiteSubject"].as_str().map(str::to_owned),
            display_name: None,
        });
        let response = router.clone().oneshot(request).in_system_scope().await?;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body: Value = serde_json::from_slice(&body)?;
        let expected = match case["error"].as_str() {
            Some(code) => (StatusCode::CONFLICT, code.to_owned()),
            None => (
                StatusCode::SERVICE_UNAVAILABLE,
                "suite_unavailable".to_owned(),
            ),
        };
        let code = body["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert_eq!((status, code), expected, "{}", case["name"]);
        answers.push(status);
    }
    assert_eq!(answers.len(), 5);
    Ok(())
}
