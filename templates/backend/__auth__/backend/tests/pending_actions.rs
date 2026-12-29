//! What an agent may not do alone waits until its user decides, on PostgreSQL.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::{
    activity,
    support::world::{Answer, MANAGE_URL, OWNER, STRANGER, TestResult, World, send, text},
};

const ALL: &[&str] = &["items:read", "items:write", "items:delete"];
const PENDING: &str = "/pending-actions";

struct Question {
    world: World,
    grant: String,
    item: String,
    action: String,
}

impl Question {
    /// The agent of the owner asks to delete an item.
    async fn ask() -> TestResult<Self> {
        let world = World::start().await?;
        let grant = world.connect().await?;
        let allowed = world.allow(&grant, ALL).await?;
        assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
        let body = json!({ "name": "tent" });
        let session = world.session(OWNER)?;
        let created = world.send(&session, Method::POST, "/items", body).await?;
        let item = text(&created.body, "id")?;
        let action = ask_to_delete(&world, &item).await?;
        Ok(Self {
            world,
            grant,
            item,
            action,
        })
    }

    async fn decide(&self, token: &str, decision: &str) -> TestResult<Answer> {
        let path = format!("{PENDING}/{}/{decision}", self.action);
        self.world
            .send(token, Method::POST, &path, Value::Null)
            .await
    }

    async fn item_status(&self) -> TestResult<StatusCode> {
        let path = format!("/items/{}", self.item);
        let session = self.world.session(OWNER)?;
        Ok(self.world.get(&session, &path).await?.status)
    }

    async fn listed(&self, subject: &str) -> TestResult<Value> {
        let listed = self
            .world
            .get(&self.world.session(subject)?, PENDING)
            .await?;
        assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
        Ok(listed.body)
    }
}

async fn ask_to_delete(world: &World, item: &str) -> TestResult<String> {
    let path = format!("/items/{item}");
    let asked = world
        .send(&world.agent()?, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(asked.status, StatusCode::ACCEPTED, "{}", asked.body);
    assert_eq!(text(&asked.body, "code")?, "approval_required");
    assert_eq!(text(&asked.body, "manageUrl")?, MANAGE_URL);
    text(&asked.body, "actionId")
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_deletion_waits_for_the_user_and_runs_once() -> TestResult {
    let question = Question::ask().await?;
    assert_eq!(question.item_status().await?, StatusCode::OK);
    let again = ask_to_delete(&question.world, &question.item).await?;
    assert_eq!(again, question.action);

    let listed = question.listed(OWNER).await?;
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
    let shown = &listed[0];
    assert_eq!(shown["kind"], "item.delete");
    assert_eq!(shown["state"], "pending");
    assert_eq!(shown["via"], "oauth_client");
    assert_eq!(shown["viaId"], question.grant);
    assert_eq!(
        shown["target"],
        json!({ "id": question.item, "name": "tent" })
    );

    let session = question.world.session(OWNER)?;
    let approved = question.decide(&session, "approve").await?;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    assert_eq!(approved.body["state"], "done");
    assert_eq!(question.item_status().await?, StatusCode::NOT_FOUND);
    for decision in ["approve", "reject"] {
        let late = question.decide(&session, decision).await?;
        late.assert(StatusCode::CONFLICT, "action_decided");
        assert_eq!(late.body["error"]["details"]["state"], "done");
    }

    let entries = activity::feed(&question.world, OWNER).await?;
    let deletions: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["action"] == "item.deleted")
        .collect();
    assert_eq!(deletions.len(), 1, "{entries:?}");
    assert_eq!(deletions[0]["via"]["kind"], "oauth_client");
    assert_eq!(deletions[0]["decision"]["answer"], "approved");
    assert_eq!(deletions[0]["decision"]["pendingActionId"], question.action);
    let export = question.world.get(&session, "/me/export").await?;
    let exported = export.body.to_string();
    assert!(exported.contains(&question.action), "{exported}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rejected_deletion_never_runs() -> TestResult {
    let question = Question::ask().await?;
    let session = question.world.session(OWNER)?;
    let rejected = question.decide(&session, "reject").await?;
    assert_eq!(rejected.body["state"], "rejected", "{}", rejected.body);
    let late = question.decide(&session, "approve").await?;
    late.assert(StatusCode::CONFLICT, "action_decided");
    assert_eq!(question.item_status().await?, StatusCode::OK);

    let entries = activity::feed(&question.world, OWNER).await?;
    let entry = entries
        .iter()
        .find(|entry| entry["decision"]["answer"] == "rejected")
        .ok_or("the rejection has no entry")?;
    assert_eq!(entry["action"], "item.deleted");
    assert_eq!(entry["outcome"], "denied");
    assert_eq!(entry["via"]["id"], question.grant);
    assert_eq!(entry["decision"]["pendingActionId"], question.action);
    assert!(!entry.to_string().contains(&question.item), "{entry}");

    let path = format!("/items/{}", question.item);
    let agent = question.world.agent()?;
    let again = question
        .world
        .send(&agent, Method::DELETE, &path, Value::Null)
        .await?;
    again.assert(StatusCode::CONFLICT, "action_rejected");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_the_session_of_the_same_account_sees_and_decides() -> TestResult {
    let question = Question::ask().await?;
    let world = &question.world;
    assert_eq!(question.listed(STRANGER).await?, json!([]));
    let stranger = world.session(STRANGER)?;
    let (_, script) = world.api_token(ALL).await?;
    for decision in ["approve", "reject"] {
        let foreign = question.decide(&stranger, decision).await?;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        for credential in [world.agent()?, script.clone()] {
            let refused = question.decide(&credential, decision).await?;
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
        }
    }
    let listed = world.get(&world.agent()?, PENDING).await?;
    assert_eq!(listed.status, StatusCode::FORBIDDEN, "{}", listed.body);
    assert_eq!(question.item_status().await?, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoked_agent_leaves_nothing_to_approve() -> TestResult {
    let question = Question::ask().await?;
    let session = question.world.session(OWNER)?;
    let grant = format!("/agent-grants/{}", question.grant);
    let revoked = question
        .world
        .send(&session, Method::DELETE, &grant, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
    assert_eq!(question.listed(OWNER).await?, json!([]));
    let late = question.decide(&session, "approve").await?;
    late.assert(StatusCode::CONFLICT, "action_decided");
    assert_eq!(late.body["error"]["details"]["state"], "cancelled");
    assert_eq!(question.item_status().await?, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_item_that_changed_after_the_question_stays() -> TestResult {
    let question = Question::ask().await?;
    let session = question.world.session(OWNER)?;
    let path = format!("/items/{}", question.item);
    let body = json!({ "name": "tent and pegs" });
    let renamed = question
        .world
        .send(&session, Method::PUT, &path, body)
        .await?;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    let listed = question.listed(OWNER).await?;
    assert_eq!(listed[0]["outdated"], true, "{listed}");
    assert_eq!(listed[0]["target"]["name"], "tent and pegs");
    let outdated = question.decide(&session, "approve").await?;
    outdated.assert(StatusCode::CONFLICT, "action_outdated");
    assert_eq!(question.item_status().await?, StatusCode::OK);
    let asked = ask_to_delete(&question.world, &question.item).await?;
    assert_ne!(asked, question.action);
    let listed = question.listed(OWNER).await?;
    assert_eq!(listed[0]["id"], asked, "{listed}");
    assert_eq!(listed[0].get("outdated"), None);
    assert_eq!(listed[1]["id"], question.action);
    assert_eq!(listed[1]["state"], "cancelled");

    let export = question.world.get(&session, "/me/export").await?;
    let categories = export.body["categories"].as_array();
    let exported = categories
        .and_then(|all| all.iter().find(|one| one["category"] == "pending_actions"))
        .ok_or("the export has no pending actions")?;
    let open = exported["records"]
        .as_array()
        .and_then(|records| records.iter().find(|record| record["id"] == asked))
        .ok_or("the export misses the open action")?;
    assert_eq!(open["payload"]["itemId"], question.item);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_token_asks_only_when_the_user_says_so() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    for asks_first in [json!(null), json!(["items:delete"])] {
        let body = json!({
            "name": "script", "permissions": ALL, "askFirst": asks_first, "expiresInDays": 90
        });
        let created = world
            .send(&session, Method::POST, "/api-tokens", body)
            .await?;
        let secret = text(&created.body, "token")?;
        let body = json!({ "name": "tent" });
        let item = world.send(&secret, Method::POST, "/items", body).await?;
        let path = format!("/items/{}", text(&item.body, "id")?);
        let deleted = world
            .send(&secret, Method::DELETE, &path, Value::Null)
            .await?;
        let expected = if asks_first.is_null() {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::ACCEPTED
        };
        assert_eq!(deleted.status, expected, "{}", deleted.body);
    }
    let missing = format!("/items/{}", uuid::Uuid::now_v7());
    world.allow(&world.connect().await?, ALL).await?;
    let nothing = world
        .send(&world.agent()?, Method::DELETE, &missing, Value::Null)
        .await?;
    assert_eq!(nothing.status, StatusCode::NOT_FOUND, "{}", nothing.body);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_approval_and_a_question_that_wait_for_an_erasure_change_nothing() -> TestResult {
    let question = Question::ask().await?;
    let world = &question.world;
    let session = world.session(OWNER)?;
    let mut held = world.pool.begin().await?;
    sqlx::query("SELECT 1 FROM sync_revisions FOR UPDATE")
        .execute(&mut *held)
        .await?;
    let start = |token: String, method, path: String| {
        let router = world.router.clone();
        tokio::spawn(async move { send(router, token, method, &path, Value::Null).await })
    };
    let erase = start(session.clone(), Method::DELETE, "/me".to_owned());
    world.blocked(1).await?;
    let late = [
        start(
            session,
            Method::POST,
            format!("{PENDING}/{}/approve", question.action),
        ),
        start(
            world.agent()?,
            Method::DELETE,
            format!("/items/{}", question.item),
        ),
    ];
    world.blocked(3).await?;
    held.commit().await?;
    let erased = erase.await?.map_err(|error| error.to_string())?;
    assert!(erased.status.is_success(), "{}", erased.body);
    for answer in late {
        let answer = answer.await?.map_err(|error| error.to_string())?;
        assert!(answer.status.is_client_error(), "{}", answer.body);
    }
    for table in [
        "items",
        "pending_actions",
        "client_grants",
        "user_identities",
    ] {
        assert_eq!(world.count(table).await?, 0, "{table}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_during_an_approval_finishes_and_leaves_no_action() -> TestResult {
    let question = Question::ask().await?;
    let world = &question.world;
    let session = world.session(OWNER)?;
    let mut held = world.pool.begin().await?;
    sqlx::query("SELECT 1 FROM sync_revisions FOR UPDATE")
        .execute(&mut *held)
        .await?;
    let start = |method, path: String| {
        let (router, session) = (world.router.clone(), session.clone());
        tokio::spawn(async move { send(router, session, method, &path, Value::Null).await })
    };
    let approve = start(
        Method::POST,
        format!("{PENDING}/{}/approve", question.action),
    );
    world.blocked(1).await?;
    let erase = start(Method::DELETE, "/me".to_owned());
    world.blocked(2).await?;
    held.commit().await?;
    let approved = approve.await?.map_err(|error| error.to_string())?;
    assert_eq!(approved.status, StatusCode::OK, "{}", approved.body);
    let erased = erase.await?.map_err(|error| error.to_string())?;
    assert!(erased.status.is_success(), "{}", erased.body);
    for table in [
        "items",
        "pending_actions",
        "client_grants",
        "user_identities",
    ] {
        assert_eq!(world.count(table).await?, 0, "{table}");
    }
    Ok(())
}
