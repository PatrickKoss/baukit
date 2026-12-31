//! API tokens and OAuth clients that the user limited to chosen items, on PostgreSQL.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::time::timeout;
use uuid::Uuid;

{% if context.mcp and context.auth_oidc %}use crate::support::{
    sessions,
    world::{AGENT, MCP_RESOURCE, OWNER, STRANGER, TestResult, World, change, text},
};
{% else %}use crate::support::world::{OWNER, STRANGER, TestResult, World, change, text};
{% endif %}
const ALL: &[&str] = &["items:read", "items:write", "items:delete"];
const PAGE: usize = 50;
const ADD_A_PAGE: &str = "INSERT INTO items (owner_id, id, name, created_at, revision) \
     SELECT owner_id, gen_random_uuid(), 'peg', created_at + number * interval '1 second', revision \
     FROM items, generate_series(1, 50) AS number WHERE name = 'Tent'";

struct Items {
    chosen: String,
    other: String,
}

async fn create(world: &World, subject: &str, name: &str) -> TestResult<String> {
    let session = world.session(subject)?;
    let body = json!({ "name": name });
    let created = world.send(&session, Method::POST, "/items", body).await?;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    text(&created.body, "id")
}

async fn two_items(world: &World) -> TestResult<Items> {
    Ok(Items {
        chosen: create(world, OWNER, "tent").await?,
        other: create(world, OWNER, "diary").await?,
    })
}

async fn limited_token(world: &World, item: &str) -> TestResult<String> {
    let body = json!({
        "name": "script", "permissions": ALL, "expiresInDays": 1, "resources": { "item": [item] }
    });
    let session = world.session(OWNER)?;
    let created = world
        .send(&session, Method::POST, "/api-tokens", body)
        .await?;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let chosen = json!({ "item": [item] });
    assert_eq!(created.body.get("resources"), Some(&chosen));
    text(&created.body, "token")
}

async fn limit(world: &World, grant: &str, resources: Value) -> TestResult {
    let mut wanted = change(ALL);
    let fields = wanted.as_object_mut().ok_or("no fields to change")?;
    fields.insert("resources".to_owned(), resources.clone());
    let path = format!("/agent-grants/{grant}");
    let session = world.session(OWNER)?;
    let changed = world.send(&session, Method::PATCH, &path, wanted).await?;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(changed.body.get("resources"), Some(&resources));
    Ok(())
}

fn ids(items: &Value) -> Vec<&str> {
    let items = items.as_array().into_iter().flatten();
    items.filter_map(|item| item["id"].as_str()).collect()
}

/// `token` reads and changes the chosen item, and the other one does not exist for it.
async fn reaches_only(world: &World, token: &str, items: &Items) -> TestResult {
    let list = world.get(token, "/items").await?;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    assert_eq!(ids(&list.body), [items.chosen.as_str()], "{}", list.body);

    let renamed = json!({ "name": "renamed" });
    for (item, expected) in [
        (&items.chosen, StatusCode::OK),
        (&items.other, StatusCode::NOT_FOUND),
    ] {
        let path = format!("/items/{item}");
        let read = world.get(token, &path).await?;
        assert_eq!(read.status, expected, "{}", read.body);
        let written = world
            .send(token, Method::PUT, &path, renamed.clone())
            .await?;
        assert_eq!(written.status, expected, "{}", written.body);
    }
    let path = format!("/items/{}", items.other);
    let deleted = world
        .send(token, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(deleted.status, StatusCode::NOT_FOUND, "{}", deleted.body);
    let untouched = world.get(&world.session(OWNER)?, &path).await?;
    assert_eq!(text(&untouched.body, "name")?, "diary");

    let created = world.send(token, Method::POST, "/items", renamed).await?;
    created.assert(StatusCode::FORBIDDEN, "selection_unsupported");
    let pulled = world.get(token, "/sync/items").await?;
    pulled.assert(StatusCode::FORBIDDEN, "selection_unsupported");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_api_token_reaches_only_its_chosen_item() -> TestResult {
    let world = World::start().await?;
    let items = two_items(&world).await?;
    let token = limited_token(&world, &items.chosen).await?;
    reaches_only(&world, &token, &items).await?;

    let path = format!("/items/{}", items.chosen);
    let deleted = world
        .send(&token, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    let list = world.get(&token, "/items").await?;
    assert_eq!(list.body, json!([]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_assistant_reaches_only_its_chosen_item_until_it_may_again() -> TestResult {
    let world = World::start().await?;
    let items = two_items(&world).await?;
    let grant = world.connect().await?;
    let agent = world.agent()?;
    limit(&world, &grant, json!({ "item": [items.chosen] })).await?;
    reaches_only(&world, &agent, &items).await?;
{% if context.mcp and context.auth_oidc %}
    let scopes = "items:read";
    let mcp_agent = sessions::agent_token(&world.issuer, OWNER, AGENT, MCP_RESOURCE, scopes)?;
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "list_items", "arguments": {} }
    });
    let called = world.send(&mcp_agent, Method::POST, "/mcp", body).await?;
    assert_eq!(called.status, StatusCode::OK, "{}", called.body);
    let listed = &called.body["result"]["structuredContent"]["items"];
    assert_eq!(ids(listed), [items.chosen.as_str()], "{}", called.body);
{% endif %}
    limit(&world, &grant, Value::Null).await?;
    let list = world.get(&agent, "/items").await?;
    assert_eq!(ids(&list.body).len(), 2, "{}", list.body);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_approval_fails_after_the_user_chose_another_item() -> TestResult {
    let world = World::start().await?;
    let items = two_items(&world).await?;
    let grant = world.connect().await?;
    limit(&world, &grant, json!({ "item": [items.chosen] })).await?;
    let path = format!("/items/{}", items.chosen);
    let asked = world
        .send(&world.agent()?, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(asked.status, StatusCode::ACCEPTED, "{}", asked.body);

    let session = world.session(OWNER)?;
    let approve = format!(
        "/pending-actions/{}/approve",
        text(&asked.body, "actionId")?
    );
    limit(&world, &grant, json!({ "item": [items.other] })).await?;
    let refused = world
        .send(&session, Method::POST, &approve, Value::Null)
        .await?;
    refused.assert(StatusCode::FORBIDDEN, "permission_denied");
    assert_eq!(world.get(&session, &path).await?.status, StatusCode::OK);

    limit(&world, &grant, json!({ "item": [items.chosen] })).await?;
    let approved = world
        .send(&session, Method::POST, &approve, Value::Null)
        .await?;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    let gone = world.get(&session, &path).await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_user_chooses_from_their_own_items_only() -> TestResult {
    let world = World::start().await?;
    let foreign = create(&world, STRANGER, "tent of a stranger").await?;
    let tent = create(&world, OWNER, "Tent").await?;
    sqlx::query(ADD_A_PAGE).execute(&world.pool).await?;
    let session = world.session(OWNER)?;

    let first = world.get(&session, "/selectable/item").await?;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let cursor = text(&first.body, "nextCursor")?;
    let path = format!("/selectable/item?cursor={cursor}");
    let last = world.get(&session, &path).await?;
    assert_eq!(last.body["nextCursor"], Value::Null, "{}", last.body);
    let first = ids(&first.body["items"]);
    assert_eq!(first.len(), PAGE);
    assert!(!first.contains(&tent.as_str()));
    assert_eq!(ids(&last.body["items"]), [tent.as_str()]);

    for path in [
        "/selectable/item?search=tent".to_owned(),
        format!("/selectable/item?ids={tent},{foreign},{}", Uuid::now_v7()),
    ] {
        let found = world.get(&session, &path).await?;
        assert_eq!(
            found.body["items"],
            json!([{ "id": tent, "name": "Tent" }]),
            "{path}"
        );
    }

    let body = json!({
        "name": "script", "permissions": ALL, "expiresInDays": 1, "resources": { "item": [foreign] }
    });
    let refused = world
        .send(&session, Method::POST, "/api-tokens", body)
        .await?;
    refused.assert(StatusCode::BAD_REQUEST, "invalid_resources");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn limited_writes_do_not_lock_unchosen_items() -> TestResult {
    let world = World::start().await?;
    let items = two_items(&world).await?;
    let token = limited_token(&world, &items.chosen).await?;
    let other_id = Uuid::parse_str(&items.other)?;
    let path = format!("/items/{}", items.other);

    let mut lock = world.pool.begin().await?;
    let locked: Uuid = sqlx::query_scalar("SELECT id FROM items WHERE id = $1 FOR UPDATE")
        .bind(other_id)
        .fetch_one(&mut *lock)
        .await?;
    assert_eq!(locked, other_id);

    let limit = Duration::from_secs(5);
    let updated = timeout(
        limit,
        world.send(&token, Method::PUT, &path, json!({ "name": "renamed" })),
    )
    .await??;
    assert_eq!(updated.status, StatusCode::NOT_FOUND, "{}", updated.body);

    let deleted = timeout(
        limit,
        world.send(&token, Method::DELETE, &path, Value::Null),
    )
    .await??;
    assert_eq!(deleted.status, StatusCode::NOT_FOUND, "{}", deleted.body);

    lock.rollback().await?;
    Ok(())
}
