//! API tokens and connected OAuth clients on PostgreSQL, through the router that the binary serves.

use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::sessions::{self, AUDIENCE};
{% if context.mcp and context.auth_oidc %}use crate::support::world::{
    AGENT, MANAGE_URL, MCP_RESOURCE, OWNER, STRANGER, TestResult, World, change, send,
};
{% else %}use crate::support::world::{MANAGE_URL, OWNER, STRANGER, TestResult, World, change, send};
{% endif %}
/// Every route that manages credentials, with `id` in place of the ID.
fn credential_requests(id: &str) -> Vec<(Method, String, Value)> {
    let token = json!({ "name": "more", "permissions": ["items:read"], "expiresInDays": 1 });
    let mut requests = vec![
        (Method::GET, "/permissions".to_owned(), Value::Null),
        (Method::GET, "/selectable/item".to_owned(), Value::Null),
        (Method::GET, "/api-tokens".to_owned(), Value::Null),
        (Method::POST, "/api-tokens".to_owned(), token),
        (Method::GET, "/agent-grants".to_owned(), Value::Null),
    ];
    requests.extend(id_requests(id, id));
    requests
}

fn id_requests(token: &str, grant: &str) -> [(Method, String, Value); 4] {
    let grant = format!("/agent-grants/{grant}");
    [
        (Method::DELETE, format!("/api-tokens/{token}"), Value::Null),
        (Method::PATCH, grant.clone(), change(&["items:write"])),
        (Method::POST, format!("{grant}/reconnect"), Value::Null),
        (Method::DELETE, grant, Value::Null),
    ]
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_api_token_does_what_it_may_until_it_is_revoked() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let (id, secret) = world.api_token(&["items:read"]).await?;

    let read = world.get(&secret, "/items").await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let body = json!({ "name": "forbidden" });
    let write = world.send(&secret, Method::POST, "/items", body).await?;
    write.assert(StatusCode::FORBIDDEN, "permission_denied");
    for (method, path, body) in credential_requests(&id) {
        let answer = world.send(&secret, method, &path, body).await?;
        answer.assert(StatusCode::FORBIDDEN, "permission_denied");
    }

    for path in ["/api-tokens", "/me/export"] {
        let answer = world.get(&session, path).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        assert!(answer.body.to_string().contains(&id), "{path}");
        assert!(!answer.body.to_string().contains(&secret), "{path}");
    }

    let path = format!("/api-tokens/{id}");
    let revoked = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    let after = world.get(&secret, "/items").await?;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED, "{}", after.body);
    let again = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    again.assert(StatusCode::NOT_FOUND, "api_token_not_found");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_oauth_client_does_what_its_grant_allows_until_it_is_revoked() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let agent = world.agent()?;
    let grant = world.connect().await?;
    for (method, path, body) in credential_requests(&grant) {
        let answer = world.send(&agent, method, &path, body).await?;
        answer.assert(StatusCode::FORBIDDEN, "permission_denied");
    }

    let item = json!({ "name": "from the agent" });
    let refused = world
        .send(&agent, Method::POST, "/items", item.clone())
        .await?;
    refused.assert(StatusCode::FORBIDDEN, "grant_required");
    let details = &refused.body["error"]["details"];
    assert_eq!(details["missing"], json!(["items:write"]));
    assert_eq!(details["manageUrl"], MANAGE_URL);

    let changed = world.allow(&grant, &["items:read", "items:write"]).await?;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let written = world.send(&agent, Method::POST, "/items", item).await?;
    assert_eq!(written.status, StatusCode::CREATED, "{}", written.body);
{% if context.mcp and context.auth_oidc %}    let mcp_agent = sessions::agent_token(&world.issuer, OWNER, AGENT, MCP_RESOURCE, "items:read")?;
    let tools = world.list_tools(&mcp_agent).await?;
    assert_eq!(tools.body["result"]["tools"][0]["name"], "list_items");
{% endif %}
    let path = format!("/agent-grants/{grant}");
    let revoked = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    let after = world.get(&agent, "/items").await?;
    after.assert(StatusCode::FORBIDDEN, "grant_required");
{% if context.mcp and context.auth_oidc %}    let after = world.list_tools(&mcp_agent).await?;
    assert_eq!(after.status, StatusCode::FORBIDDEN, "{}", after.body);
    assert!(
        after.body.to_string().contains(MANAGE_URL),
        "{}",
        after.body
    );
{% endif %}
    let path = format!("{path}/reconnect");
    let reconnected = world
        .send(&session, Method::POST, &path, Value::Null)
        .await?;
    assert_eq!(reconnected.status, StatusCode::OK, "{}", reconnected.body);
    assert_ne!(reconnected.body["id"], json!(grant));
    assert_eq!(reconnected.body["permissions"], json!(["items:read"]));
    assert_eq!(world.get(&agent, "/items").await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_own_app_that_is_not_listed_keeps_its_token_and_is_refused() -> TestResult {
    let world = World::start().await?;
    let unlisted = "{{ context.app_name }}-unlisted";
    let scopes = "openid profile";
    let token = sessions::agent_token(&world.issuer, OWNER, unlisted, AUDIENCE, scopes)?;
    let item = json!({ "name": "from the own app" });
    for (method, path, body, code) in [
        (Method::GET, "/me", Value::Null, "permission_denied"),
        (Method::GET, "/items", Value::Null, "grant_required"),
        (Method::POST, "/items", item, "grant_required"),
    ] {
        let answer = world.send(&token, method, path, body).await?;
        answer.assert(StatusCode::FORBIDDEN, code);
        assert!(!answer.headers.contains_key(header::WWW_AUTHENTICATE));
    }
    world.account(OWNER).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn credentials_of_another_account_answer_like_an_unused_id() -> TestResult {
    let world = World::start().await?;
    let (token, _) = world.api_token(&["items:read"]).await?;
    let grant = world.connect().await?;
    let stranger = world.session(STRANGER)?;
    let unused = Uuid::now_v7().to_string();
    let foreign = id_requests(&token, &grant);
    for ((method, path, body), (_, unused, _)) in
        foreign.into_iter().zip(id_requests(&unused, &unused))
    {
        let expected_code = if path.starts_with("/api-tokens/") {
            "api_token_not_found"
        } else {
            "agent_grant_not_found"
        };
        let answer = world
            .send(&stranger, method.clone(), &path, body.clone())
            .await?;
        answer.assert(StatusCode::NOT_FOUND, expected_code);
        let unused = world.send(&stranger, method, &unused, body).await?;
        assert_eq!(answer.code(), unused.code(), "{path}");
        assert_eq!(answer.status, unused.status, "{path}");
    }
    for path in ["/api-tokens", "/agent-grants"] {
        assert_eq!(world.get(&stranger, path).await?.body, json!([]), "{path}");
        let own = world.get(&world.session(OWNER)?, path).await?;
        assert_eq!(own.body[0]["active"], true, "{path}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_request_outside_the_bounds_says_what_is_wrong() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let grant = world.connect().await?;
    let token = |permission: &str, days: i64| json!({ "name": "script", "permissions": [permission], "expiresInDays": days });
    for days in [0, 366] {
        let body = token("items:read", days);
        let answer = world
            .send(&session, Method::POST, "/api-tokens", body)
            .await?;
        answer.assert(StatusCode::BAD_REQUEST, "validation_failed");
        let details = &answer.body["error"]["details"];
        assert!(details["expiresInDays"].is_string(), "{details}");
    }
    let unknown = [
        world
            .send(
                &session,
                Method::POST,
                "/api-tokens",
                token("notes:read", 1),
            )
            .await?,
        world.allow(&grant, &["items:read", "notes:read"]).await?,
    ];
    for answer in unknown {
        answer.assert(StatusCode::BAD_REQUEST, "unknown_permission");
        let details = &answer.body["error"]["details"];
        assert_eq!(details["permissions"], json!(["notes:read"]));
    }
    let limit = 20;
    for _ in 0..limit {
        world.api_token(&["items:read"]).await?;
    }
    let body = token("items:read", 1);
    let answer = world
        .send(&session, Method::POST, "/api-tokens", body)
        .await?;
    answer.assert(StatusCode::CONFLICT, "api_token_limit_reached");
    assert_eq!(answer.body["error"]["details"]["limit"], limit);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_write_that_waits_for_a_revoke_changes_nothing() -> TestResult {
    let world = World::start().await?;
    let (token, secret) = world.api_token(&["items:read", "items:write"]).await?;
    assert_eq!(world.get(&secret, "/items").await?.status, StatusCode::OK);
    let revoke = "UPDATE api_tokens SET revoked_at = now() WHERE id = $1";
    let answer = world.write_during(secret, revoke, &token).await?;
    answer.assert(StatusCode::UNAUTHORIZED, "unauthenticated");
    assert_eq!(answer.headers[header::WWW_AUTHENTICATE], "Bearer");

    let grant = world.connect().await?;
    world.allow(&grant, &["items:read", "items:write"]).await?;
    let revoke = "UPDATE client_grants SET revoked_at = now() WHERE id = $1";
    let answer = world.write_during(world.agent()?, revoke, &grant).await?;
    answer.assert(StatusCode::FORBIDDEN, "grant_required");

    assert_eq!(world.count("items").await?, 0);
    let entries = "baukit_activity_entries WHERE target_kind = 'item'";
    assert_eq!(
        world.count(entries).await?,
        0,
        "a refused write has no entry"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_client_at_its_daily_limit_reads_on_and_writes_nothing() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let agent = world.agent()?;
    let grant = world.connect().await?;
    let path = format!("/agent-grants/{grant}");
    let mut limited = change(&["items:read", "items:write"]);
    limited["writeLimitPerDay"] = json!(0);
    let refused = world
        .send(&session, Method::PATCH, &path, limited.clone())
        .await?;
    assert!(refused.status.is_client_error(), "{}", refused.body);
    limited["writeLimitPerDay"] = json!(1);
    limited["spendLimitPerDay"] = json!(50);
    let changed = world.send(&session, Method::PATCH, &path, limited).await?;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let listed = world.get(&session, "/agent-grants").await?;
    assert_eq!(listed.body[0]["writeLimitPerDay"], 1);
    let unaware = change(&["items:read", "items:write"]);
    let kept = world
        .send(&session, Method::PATCH, &path, unaware.clone())
        .await?;
    assert_eq!(kept.body["writeLimitPerDay"], 1, "{}", kept.body);
    assert_eq!(kept.body["spendLimitPerDay"], 50, "{}", kept.body);

    let item = json!({ "name": "from the agent" });
    let first = world
        .send(&agent, Method::POST, "/items", item.clone())
        .await?;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    let also_after_midnight = "INSERT INTO credential_usage (owner_id, credential_id, day, writes) \
         SELECT owner_id, credential_id, day + 1, writes FROM credential_usage";
    sqlx::query(also_after_midnight)
        .execute(&world.pool)
        .await?;
    let second = world.send(&agent, Method::POST, "/items", item).await?;
    second.assert(StatusCode::TOO_MANY_REQUESTS, "grant_limit_reached");
    let details = &second.body["error"]["details"];
    assert_eq!(details["limit"], 1);
    assert_eq!(details["manageUrl"], MANAGE_URL);
    assert!(details["resetsAt"].is_string(), "{details}");
    assert!(second.headers.get(header::RETRY_AFTER).is_none());
    assert_eq!(world.count("items").await?, 1);
    assert_eq!(world.get(&agent, "/items").await?.status, StatusCode::OK);

    let mut unlimited = unaware;
    unlimited["writeLimitPerDay"] = Value::Null;
    unlimited["spendLimitPerDay"] = Value::Null;
    let removed = world
        .send(&session, Method::PATCH, &path, unlimited)
        .await?;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert!(removed.body.get("writeLimitPerDay").is_none());
    assert!(removed.body.get("spendLimitPerDay").is_none());
    let item = json!({ "name": "after the limit" });
    let third = world.send(&agent, Method::POST, "/items", item).await?;
    assert_eq!(third.status, StatusCode::CREATED, "{}", third.body);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_during_a_write_finishes_and_leaves_no_credential() -> TestResult {
    let world = World::start().await?;
    let (_, secret) = world.api_token(&["items:read", "items:write"]).await?;
    world.connect().await?;
    let body = json!({ "name": "first" });
    let first = world.send(&secret, Method::POST, "/items", body).await?;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);

    let mut held = world.pool.begin().await?;
    sqlx::query("SELECT 1 FROM sync_revisions FOR UPDATE")
        .execute(&mut *held)
        .await?;
    let body = json!({ "name": "second" });
    let write = send(
        world.router.clone(),
        secret.clone(),
        Method::POST,
        "/items",
        body,
    );
    let write = tokio::spawn(write);
    world.blocked(1).await?;
    let erase = send(
        world.router.clone(),
        world.session(OWNER)?,
        Method::DELETE,
        "/me",
        Value::Null,
    );
    let erase = tokio::spawn(erase);
    world.blocked(2).await?;
    held.commit().await?;

    let written = write.await?.map_err(|error| error.to_string())?;
    assert_eq!(written.status, StatusCode::CREATED, "{}", written.body);
    let erased = erase.await?.map_err(|error| error.to_string())?;
    assert!(erased.status.is_success(), "{}", erased.body);
    for table in [
        "items",
        "api_tokens",
        "client_grants",
        "pending_actions",
        "credential_usage",
        "spend_holds",
        "baukit_activity_feeds",
        "baukit_activity_entries",
        "user_identities",
    ] {
        assert_eq!(world.count(table).await?, 0, "{table}");
    }
    let after = world.get(&secret, "/items").await?;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED, "{}", after.body);
    let agent = world.get(&world.agent()?, "/items").await?;
    assert!(agent.status.is_client_error(), "{}", agent.body);
    assert_eq!(world.count("client_grants").await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_credential_without_chosen_objects_reaches_everything() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let item = json!({ "name": "Shopping" });
    let item = world.send(&session, Method::POST, "/items", item).await?;
    world.api_token(&["items:read"]).await?;
    let grant = world.connect().await?;
    for path in ["/api-tokens", "/agent-grants"] {
        let listed = world.get(&session, path).await?;
        assert_eq!(listed.body[0]["resources"], Value::Null, "{path}");
    }

    let objects = [
        json!({}),
        json!({ "item": [] }),
        json!({ "folder": [item.body["id"]] }),
        json!({ "item": [Uuid::now_v7()] }),
    ];
    for objects in objects {
        let mut token =
            json!({ "name": "script", "permissions": ["items:read"], "expiresInDays": 1 });
        token["resources"] = objects.clone();
        let refused = world
            .send(&session, Method::POST, "/api-tokens", token)
            .await?;
        refused.assert(StatusCode::BAD_REQUEST, "invalid_resources");
        let mut narrowed = change(&["items:read"]);
        narrowed["resources"] = objects;
        let path = format!("/agent-grants/{grant}");
        let refused = world.send(&session, Method::PATCH, &path, narrowed).await?;
        refused.assert(StatusCode::BAD_REQUEST, "invalid_resources");
    }
    let unknown = world.get(&session, "/selectable/folder").await?;
    unknown.assert(StatusCode::NOT_FOUND, "object_type_not_found");
    Ok(())
}
