//! The activity feed on PostgreSQL, through the router that the binary serves.

use std::{collections::BTreeSet, error::Error};

use axum::http::{Method, StatusCode};
use baukit_audit::{
    AuditAction, AuditEvents as _, LoginMethod, Outcome, TransactionalAuditEvents as _, Via,
};
use baukit_auth::{access::Permission, client_grant::recheck_credential};
use baukit_core::clock::SystemClock;
use baukit_erasure::{ErasureError, FeedScope, WriteFence, with_security_feed};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::database;
use crate::support::world::{AGENT, OWNER, STRANGER, TestResult, World, send, text};

use {{ context.app_crate }}_bin::audit_events;
use {{ context.app_crate }}_bin::product_credentials;
use {{ context.app_crate }}_postgres::FeedSignIns;
use {{ context.app_crate }}_postgres::PostgresUserRepository;

const ITEMS_WRITE: &str = "items:write";

fn feed_path() -> String {
    let now = Timestamp::now();
    let from = now - SignedDuration::from_hours(24);
    let to = now + SignedDuration::from_mins(1);
    format!("/me/activity?from={from}&to={to}")
}

async fn feed(world: &World, subject: &str) -> TestResult<Vec<Value>> {
    let page = world.get(&world.session(subject)?, &feed_path()).await?;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let items = page.body.get("items").and_then(Value::as_array);
    Ok(items.ok_or("the page has no items")?.clone())
}

/// The action, the credential and the target of each entry, oldest first.
fn outline(entries: &[Value]) -> Vec<(&str, &str, Option<&str>)> {
    let part = |entry, path| Value::pointer(entry, path).and_then(Value::as_str);
    let mut outline: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                part(entry, "/action").unwrap_or_default(),
                part(entry, "/via/kind").unwrap_or_default(),
                part(entry, "/target/label"),
            )
        })
        .collect();
    outline.reverse();
    outline
}

async fn item(world: &World, token: &str, name: &str) -> TestResult<String> {
    let body = json!({ "name": name });
    let created = world.send(token, Method::POST, "/items", body).await?;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    text(&created.body, "id")
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_person_sees_what_the_own_account_did_and_nobody_else_does() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let (token, secret) = world.api_token(&["items:read", ITEMS_WRITE]).await?;
    let grant = world.connect().await?;
    let kept = item(&world, &secret, "kept").await?;
    let dropped = item(&world, &session, "dropped").await?;
    for name in ["renamed", "renamed again"] {
        let path = format!("/items/{kept}");
        let body = json!({ "name": name });
        let renamed = world.send(&session, Method::PUT, &path, body).await?;
        assert!(renamed.status.is_success(), "{}", renamed.body);
    }
    let path = format!("/items/{dropped}");
    let deleted = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert!(deleted.status.is_success(), "{}", deleted.body);
    let path = format!("/api-tokens/{token}");
    let revoked = world
        .send(&session, Method::DELETE, &path, Value::Null)
        .await?;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);

    let entries = feed(&world, OWNER).await?;
    let (name, token_name) = (Some("renamed again"), Some("script"));
    assert_eq!(
        outline(&entries),
        [
            ("api_token.created", "session", token_name),
            ("client_grant.created", "oauth_client", Some(AGENT)),
            ("item.created", "api_token", name),
            ("item.created", "session", None),
            ("item.updated", "session", name),
            ("item.deleted", "session", None),
            ("api_token.revoked", "session", token_name),
        ]
    );
    let find = |action: &str, via: &str| {
        entries
            .iter()
            .find(|entry| entry["action"] == action && entry["via"]["kind"] == via)
            .ok_or_else(|| format!("no {action} by {via}"))
    };
    let created = find("item.created", "api_token")?;
    assert_eq!(created["target"]["id"], json!(kept));
    assert_eq!(created["via"]["id"], json!(token));
    assert_eq!(created["via"]["label"], "script");
    assert_eq!(created["via"]["active"], false);
    let connected = find("client_grant.created", "oauth_client")?;
    assert_eq!(connected["via"]["id"], json!(grant));
    let updated = find("item.updated", "session")?;
    assert_eq!(updated["count"], 2, "repeated updates share an entry");

    assert!(feed(&world, STRANGER).await?.is_empty());
    let (_, other) = world.api_token(&["items:read"]).await?;
    for credential in [other, world.agent()?] {
        let refused = world.get(&credential, &feed_path()).await?;
        refused.assert(StatusCode::FORBIDDEN, "permission_denied");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_export_holds_the_whole_feed_of_its_account() -> TestResult {
    let world = World::start().await?;
    let session = world.session(OWNER)?;
    let first = item(&world, &session, "first").await?;
    let foreign = item(&world, &world.session(STRANGER)?, "foreign").await?;
    let owner = database::owner_pool(&world.fixture.container).await?;
    let old = Timestamp::now() - SignedDuration::from_hours(24 * 399);
    sqlx::query(
        "UPDATE baukit_activity_entries SET occurred_at = $1::timestamptz, id = $2 \
         WHERE target_id = $3",
    )
    .bind(old.to_string())
    .bind(Uuid::new_v7(uuid::Timestamp::from_unix(
        uuid::NoContext,
        old.as_second().try_into()?,
        0,
    )))
    .bind(first.parse::<Uuid>()?)
    .execute(&owner)
    .await?;
    let second = item(&world, &session, "second").await?;

    let export = world.get(&session, "/me/export").await?;
    assert_eq!(export.status, StatusCode::OK, "{}", export.body);
    let entries = export.body["categories"]
        .as_array()
        .and_then(|categories| categories.iter().find(|one| one["category"] == "activity"))
        .and_then(|activity| activity["records"].as_array())
        .ok_or_else(|| format!("no activity in {}", export.body))?;
    let targets: Vec<_> = entries
        .iter()
        .filter(|entry| entry["action"] == "item.created")
        .map(|entry| entry["targetId"].clone())
        .collect();
    assert_eq!(targets, [json!(second), json!(first)]);
    assert_eq!(entries[0]["actor"], "owner");
    assert_eq!(entries[0]["via"], "session");

    sqlx::query("UPDATE baukit_activity_entries SET target_id = $1 WHERE target_id = $2")
        .bind(foreign.parse::<Uuid>()?)
        .bind(second.parse::<Uuid>()?)
        .execute(&owner)
        .await?;
    let entries = feed(&world, OWNER).await?;
    let entry = entries
        .iter()
        .find(|entry| entry["target"]["id"] == json!(foreign))
        .ok_or("no entry about the foreign item")?;
    assert!(entry["target"]["label"].is_null(), "{entry}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_sign_in_reaches_the_feed_of_a_known_account() -> TestResult {
    let world = World::start().await?;
    assert!(feed(&world, OWNER).await?.is_empty());
    let users = PostgresUserRepository::new(
        world.pool.clone(),
        world.fixture.erasure.service.store().clone(),
    );
    let sign_ins = FeedSignIns::new(audit_events(world.pool.clone())?, users);
    for (account, outcome) in [
        (OWNER, Outcome::Succeeded),
        (OWNER, Outcome::Denied),
        ("nobody-yet", Outcome::Succeeded),
    ] {
        let login = AuditAction::Login {
            account,
            method: LoginMethod::Oidc,
            outcome,
        };
        sign_ins.record(login, Timestamp::now()).await?;
    }
    let entries = feed(&world, OWNER).await?;
    let outcomes: BTreeSet<_> = entries
        .iter()
        .map(|entry| (entry["action"].to_string(), entry["outcome"].to_string()))
        .collect();
    let login = |outcome: &str| {
        (
            json!("account.login").to_string(),
            json!(outcome).to_string(),
        )
    };
    assert_eq!(
        outcomes,
        BTreeSet::from([login("denied"), login("succeeded")])
    );
    assert_eq!(world.count("baukit_audit_entries").await?, 3);
    assert_eq!(world.count("baukit_activity_entries").await?, 2);
    Ok(())
}

/// A write of a product that rechecks its credential and records an audit entry in one transaction.
async fn audited_write(world: &World, account: Uuid, token: Uuid) -> TestResult<WriteAtRecheck> {
    let fence = WriteFence::new(world.fixture.erasure.service.store().clone(), OWNER, None);
    let scope = FeedScope::new(account, Via::ApiToken(token), fence);
    let events = audit_events(world.pool.clone())?;
    let mut transaction = with_security_feed(scope.clone(), events.begin(&world.pool)).await?;
    sqlx::query("UPDATE sync_revisions SET last_revision = last_revision + 1")
        .execute(&mut *transaction)
        .await?;
    let needed = [Permission::new(ITEMS_WRITE)];
    let via = Via::ApiToken(token);
    recheck_credential(&mut transaction, account, via, &needed, &SystemClock).await?;
    Ok(WriteAtRecheck { transaction, scope })
}

struct WriteAtRecheck {
    transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    scope: FeedScope,
}

impl WriteAtRecheck {
    async fn finish(mut self, world: &World) -> TestResult {
        let action = AuditAction::OwnDataExported {
            account: OWNER,
            request_id: Uuid::now_v7(),
        };
        let events = audit_events(world.pool.clone())?;
        let record = events.record_in(&mut self.transaction, action, Timestamp::now());
        with_security_feed(self.scope, record).await?;
        self.transaction.commit().await?;
        Ok(())
    }
}

/// Whether the account was erased, and not a deadlock or another fault of the database.
fn names_the_erasure(error: &(dyn Error + 'static)) -> bool {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if matches!(error.downcast_ref(), Some(ErasureError::ProfileErased)) {
            return true;
        }
        cause = error.source();
    }
    false
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_write_a_revoke_and_an_erasure_at_once_all_finish() -> TestResult {
    let world = World::start().await?;
    let (token, secret) = world.api_token(&["items:read", ITEMS_WRITE]).await?;
    item(&world, &secret, "first").await?;
    let account = world.account(OWNER).await?;

    let write = audited_write(&world, account, token.parse()?).await?;
    let store = world.fixture.erasure.service.store().clone();
    let users = PostgresUserRepository::new(world.pool.clone(), store.clone());
    let tokens = product_credentials(&world.pool, &users)?.tokens;
    let scope = FeedScope::new(account, Via::Session, WriteFence::new(store, OWNER, None));
    let token = token.parse()?;
    let revoke = async move { tokens.revoke(account, token).await };
    let revoke = tokio::spawn(with_security_feed(scope, revoke));
    world.blocked(1).await?;
    let (router, session) = (world.router.clone(), world.session(OWNER)?);
    let erase = send(router, session, Method::DELETE, "/me", Value::Null);
    let erase = tokio::spawn(erase);
    world.blocked(2).await?;
    write.finish(&world).await?;

    let refused = revoke.await?.err().ok_or("the revoke passed the erasure")?;
    assert!(names_the_erasure(&refused), "{refused:?}");
    let erased = erase.await?.map_err(|error| error.to_string())?;
    assert!(erased.status.is_success(), "{}", erased.body);
    for table in [
        "items",
        "api_tokens",
        "baukit_activity_feeds",
        "baukit_activity_entries",
        "user_identities",
    ] {
        assert_eq!(world.count(table).await?, 0, "{table}");
    }
    Ok(())
}
