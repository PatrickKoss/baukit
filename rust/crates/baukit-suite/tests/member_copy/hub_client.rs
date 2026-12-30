//! The fake hub and the client of the real one give the same answers.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::{
    HubClient, HubClientConfig, HubError, HubOrganizations, OrganizationRole,
    member_copy::{FakeDirectory, MemberDirectory},
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::world::{ACME, TestResult, UMBRELLA};

const PRODUCT: &str = "hebkit";
const SUBJECT: &str = "suite-test|alice";
const BODY_LIMIT: usize = 16 * 1024;
const MOST_PAGES: usize = 10;

type Cursor = Query<BTreeMap<String, String>>;

fn answer(page: Result<Value, HubError>) -> Response {
    match page {
        Ok(page) => Json(page).into_response(),
        Err(HubError::Rejected { status, code }) => {
            let status = StatusCode::from_u16(status).unwrap();
            let error = json!({ "code": code, "message": "refused", "requestId": "r" });
            (status, Json(json!({ "error": error }))).into_response()
        }
        Err(error) => panic!("the fake answered {error:?}"),
    }
}

async fn members(
    State(hub): State<FakeDirectory>,
    Path(organization): Path<Uuid>,
    Query(query): Cursor,
) -> Response {
    let cursor = query.get("cursor").map(String::as_str);
    answer(
        hub.members(organization, cursor)
            .await
            .map(|page| json!(page)),
    )
}

async fn organizations(
    State(hub): State<FakeDirectory>,
    Path(subject): Path<String>,
    Query(query): Cursor,
) -> Response {
    let cursor = query.get("cursor").map(String::as_str);
    let page = hub.organizations_for_subject(&subject, cursor).await;
    answer(page.map(|page| json!(page)))
}

async fn client_of(hub: FakeDirectory) -> TestResult<HubOrganizations> {
    let app = Router::new()
        .route("/api/platform/v1/organizations/{id}/members", get(members))
        .route(
            "/api/platform/v1/accounts/{subject}/organizations",
            get(organizations),
        )
        .with_state(hub);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let config = HubClientConfig {
        api_url: format!("http://{}/api", listener.local_addr()?),
        token: Some(LiveSecret::fixed(Secret::new(format!(
            "sbsvc_{}",
            Uuid::new_v4().simple()
        )))),
        ..HubClientConfig::default()
    };
    tokio::spawn(async move { axum::serve(listener, app).await });
    let guarded = GuardedClient::new(
        "hub",
        EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .with_error_body_limit(BODY_LIMIT)?,
    )?;
    let client = HubClient::new(&config, PRODUCT, guarded)?;
    Ok(HubOrganizations::new(Arc::new(client)))
}

async fn all_members(
    hub: &impl MemberDirectory,
    organization: Uuid,
) -> Result<Vec<(String, OrganizationRole)>, HubError> {
    let mut members = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MOST_PAGES {
        let page = hub.members(organization, cursor.as_deref()).await?;
        let items = page.items.into_iter();
        members.extend(items.map(|item| (item.suite_subject, item.account_role)));
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(members);
        }
    }
    panic!("the pages do not end")
}

async fn all_organizations(hub: &impl MemberDirectory, subject: &str) -> Vec<Uuid> {
    let mut organizations = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MOST_PAGES {
        let page = hub
            .organizations_for_subject(subject, cursor.as_deref())
            .await
            .unwrap();
        organizations.extend(page.items.into_iter().map(|item| item.organization_id));
        cursor = page.next_cursor;
        if cursor.is_none() {
            return organizations;
        }
    }
    panic!("the pages do not end")
}

async fn conforms(hub: &impl MemberDirectory, members: &FakeDirectory) {
    let both = [
        ("suite-test|alice".to_owned(), OrganizationRole::Owner),
        ("suite-test|bob".to_owned(), OrganizationRole::Billing),
    ];
    assert_eq!(all_members(hub, ACME).await, Ok(both.to_vec()));
    assert_eq!(all_organizations(hub, SUBJECT).await, [ACME, UMBRELLA]);
    assert!(all_organizations(hub, "suite-test|nobody").await.is_empty());

    members.remove(UMBRELLA, SUBJECT).await;
    assert_eq!(all_members(hub, UMBRELLA).await, Ok(Vec::new()));
    assert_eq!(all_organizations(hub, SUBJECT).await, [ACME]);
    assert_eq!(
        all_members(hub, Uuid::from_u128(1)).await,
        Err(HubError::Rejected {
            status: 404,
            code: Some("platform_organization_not_found".to_owned()),
        })
    );
}

async fn two_organizations() -> FakeDirectory {
    let hub = FakeDirectory::new(1);
    hub.allow(ACME, SUBJECT, OrganizationRole::Owner).await;
    hub.allow(ACME, "suite-test|bob", OrganizationRole::Billing)
        .await;
    hub.allow(UMBRELLA, SUBJECT, OrganizationRole::Member).await;
    hub
}

#[tokio::test]
async fn the_fake_hub_conforms() {
    let hub = two_organizations().await;
    conforms(&hub, &hub).await;
}

#[tokio::test]
async fn the_client_of_the_hub_conforms() -> TestResult {
    let hub = two_organizations().await;
    conforms(&client_of(hub.clone()).await?, &hub).await;
    Ok(())
}
