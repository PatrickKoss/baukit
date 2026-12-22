use std::{collections::BTreeMap, error::Error, net::SocketAddr, time::Duration};

use axum::{
    Router,
    body::to_bytes,
    http::{Method, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::support::{self, AUDIENCE, Quota};
use crate::support::erasure::erasure_fixture;

const LIFETIME: Duration = Duration::from_secs(60);
const RESPONSE_LIMIT: usize = 64 * 1024;
const REQUEST_ID_HEADER: &str = "x-request-id";

/// A response without its request ID, which differs on every call.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: StatusCode,
    headers: BTreeMap<String, Vec<u8>>,
    body: String,
}

struct Account<'a> {
    router: &'a Router,
    authorization: String,
}

impl Account<'_> {
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: &Value,
    ) -> Result<Answer, Box<dyn Error>> {
        let client: SocketAddr = "10.11.0.1:40000".parse()?;
        let request = support::request(
            method,
            path,
            client,
            Some(&self.authorization),
            serde_json::to_vec(body)?,
        )?;
        let response = self.router.clone().oneshot(request).await?;
        let (parts, body) = response.into_parts();
        let mut body = String::from_utf8(to_bytes(body, RESPONSE_LIMIT).await?.to_vec())?;
        if let Some(request_id) = parts.headers.get(REQUEST_ID_HEADER) {
            body = body.replace(request_id.to_str()?, "");
        }
        Ok(Answer {
            status: parts.status,
            body,
            headers: parts
                .headers
                .iter()
                .filter(|(name, _)| name.as_str() != REQUEST_ID_HEADER)
                .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
                .collect(),
        })
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_item_of_another_account_answers_like_an_unused_id() -> Result<(), Box<dyn Error>> {
    let fixture = erasure_fixture().await?;
    let composed = support::compose(&Quota::GENEROUS, Some(fixture.erasure.clone())).await?;
    let account = |subject: &str| -> Result<Account<'_>, Box<dyn Error>> {
        let claims = composed.issuer.claims(subject, AUDIENCE, LIFETIME)?;
        Ok(Account {
            router: &composed.api.router,
            authorization: format!("Bearer {}", composed.issuer.mint(&claims)?),
        })
    };
    let owner = account("item-owner")?;
    let stranger = account("item-stranger")?;
    let body = json!({ "name": "private" });
    let created = owner.send(Method::POST, "/items", &body).await?;
    assert_eq!(created.status, StatusCode::CREATED);
    let item: Value = serde_json::from_str(&created.body)?;
    let id = item["id"].as_str().ok_or("no item ID")?;

    let foreign = format!("/items/{id}");
    let unused = format!("/items/{}", Uuid::now_v7());
    for method in [Method::GET, Method::PUT, Method::DELETE] {
        let answer = stranger.send(method.clone(), &foreign, &body).await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{method}");
        assert_eq!(
            answer,
            stranger.send(method.clone(), &unused, &body).await?,
            "{method}"
        );
    }

    let kept = owner.send(Method::GET, &foreign, &Value::Null).await?;
    assert_eq!(serde_json::from_str::<Value>(&kept.body)?, item);
    Ok(())
}
