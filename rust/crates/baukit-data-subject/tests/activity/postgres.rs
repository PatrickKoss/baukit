//! `GET /me/activity` over PostgreSQL with two users.
use std::collections::BTreeMap;

use axum::Router;
use baukit_audit::{
    ActivityActor, ActivityLog as _, FeedOwner, NewActivity, PostgresActivityLog, Via,
};
use baukit_data_subject::activity::PostgresCredentialLabels;
use baukit_test::SimClock;
use jiff::Timestamp;
use jiff_sqlx::ToSqlx as _;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::support::{Accounts, Note, PERIOD, Principals, TestResult, activity, at, get, routes};

const ALICE: Uuid = Uuid::from_u128(1);
const BOB: Uuid = Uuid::from_u128(2);
const ADMIN: Uuid = Uuid::from_u128(0xad);
const ALICE_NOTE: Uuid = Uuid::from_u128(31);
const BOB_NOTE: Uuid = Uuid::from_u128(32);
const ALICE_TOKEN: Uuid = Uuid::from_u128(41);
const BOB_TOKEN: Uuid = Uuid::from_u128(42);
const ADMIN_TOKEN: Uuid = Uuid::from_u128(0xad41);
const ALICE_AGENT: Uuid = Uuid::from_u128(51);
const ALICE_OLD_AGENT: Uuid = Uuid::from_u128(52);
const PREFIX: &str = "bk_secret_prefix";

async fn token(pool: &PgPool, id: Uuid, owner: Uuid, name: &str, expires: Timestamp) -> TestResult {
    sqlx::query(
        "INSERT INTO api_tokens (id, owner_id, name, token_hash, token_prefix, created_at, expires_at)
         VALUES ($1, $2, $3, sha256($3::bytea), $4, $5, $6)",
    )
    .bind(id)
    .bind(owner)
    .bind(name)
    .bind(PREFIX)
    .bind(at(0)?.to_sqlx())
    .bind(expires.to_sqlx())
    .execute(pool)
    .await?;
    Ok(())
}

async fn grant(pool: &PgPool, id: Uuid, label: Option<&str>, replaced: bool) -> TestResult {
    sqlx::query(
        "INSERT INTO client_grants
             (id, owner_id, issuer, client_id, label, permissions, created_at, expires_at, replaced_at)
         VALUES ($1, $2, 'https://id.example', 'assistant', $3, '{}', $4, $5, $6)",
    )
    .bind(id)
    .bind(ALICE)
    .bind(label)
    .bind(at(0)?.to_sqlx())
    .bind(at(1000)?.to_sqlx())
    .bind(replaced.then(|| at(1)).transpose()?.map(|time| time.to_sqlx()))
    .execute(pool)
    .await?;
    Ok(())
}

struct World {
    _container: baukit_test::PostgresTestContainer,
    pool: PgPool,
    log: PostgresActivityLog,
    app: Router,
}

/// Alice has six entries, two of them of support and of a token that is not hers. Bob has one.
async fn world() -> TestResult<World> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    for migration in [
        baukit_audit::POSTGRES_ACTIVITY_MIGRATION_SQL,
        baukit_audit::POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL,
        baukit_auth::POSTGRES_API_TOKENS_MIGRATION_SQL,
        baukit_auth::client_grant::POSTGRES_CLIENT_GRANTS_MIGRATION_SQL,
        baukit_auth::credential_usage::POSTGRES_CREDENTIAL_LIMITS_MIGRATION_SQL,
        baukit_auth::pending_action::POSTGRES_PENDING_ACTIONS_MIGRATION_SQL,
        baukit_auth::chosen_objects::POSTGRES_CHOSEN_OBJECTS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    token(&pool, ALICE_TOKEN, ALICE, "alice laptop", at(8)?).await?;
    token(&pool, BOB_TOKEN, BOB, "bob laptop", at(1000)?).await?;
    token(&pool, ADMIN_TOKEN, ADMIN, "admin laptop", at(1000)?).await?;
    grant(&pool, ALICE_AGENT, Some("Helper"), false).await?;
    grant(&pool, ALICE_OLD_AGENT, None, true).await?;

    let log = PostgresActivityLog::new(pool.clone());
    let alice = |via, action| activity(ALICE, action, via, Some(ALICE_NOTE));
    let support = NewActivity {
        actor: ActivityActor::Support,
        ..alice(Via::ApiToken(ADMIN_TOKEN), Note::Updated)
    };
    for (entry, hour) in [
        (alice(Via::ApiToken(ALICE_TOKEN), Note::Deleted), 7),
        (alice(Via::OauthClient(ALICE_AGENT), Note::Updated), 6),
        (alice(Via::OauthClient(ALICE_OLD_AGENT), Note::Updated), 5),
        (support, 4),
        (alice(Via::ApiToken(BOB_TOKEN), Note::Updated), 3),
        (alice(Via::Session, Note::Updated), 2),
        (
            activity(BOB, Note::Deleted, Via::ApiToken(BOB_TOKEN), Some(BOB_NOTE)),
            4,
        ),
    ] {
        log.record(entry, at(hour)?).await?;
    }
    let labels =
        PostgresCredentialLabels::new(pool.clone()).with_clock(SimClock::starting_at(at(10)?));
    let app = routes(
        log.clone(),
        labels,
        Accounts(BTreeMap::from([("alice", ALICE), ("bob", BOB)])),
        Principals::default(),
    );
    Ok(World {
        _container: container,
        pool,
        log,
        app,
    })
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_user_sees_nothing_of_the_first() -> TestResult {
    let world = world().await?;
    let filtered = |filter: String| format!("{PERIOD}&{filter}");
    let of_token = filtered(format!("viaId={ALICE_TOKEN}"));
    let of_note = filtered(format!("targetId={ALICE_NOTE}"));

    let own = get(&world.app, PERIOD, Some("bob")).await?;
    assert_eq!(own.actions(), ["note.deleted"]);
    assert_eq!(own.body["items"][0]["target"]["id"], json!(BOB_NOTE));
    for path in [&of_token, &of_note] {
        assert_eq!(get(&world.app, path, Some("alice")).await?.status, 200);
        let answer = get(&world.app, path, Some("bob")).await?;
        assert_eq!(answer.body, json!({"items": [], "nextCursor": null}));
    }
    assert_eq!(
        get(&world.app, &of_token, Some("alice")).await?.actions(),
        ["note.deleted"]
    );
    assert_eq!(
        get(&world.app, &of_note, Some("alice"))
            .await?
            .actions()
            .len(),
        6
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn via_session_shows_only_what_the_caller_did_directly() -> TestResult {
    let world = world().await?;
    let support = NewActivity {
        actor: ActivityActor::Support,
        ..activity(ALICE, Note::Deleted, Via::Session, Some(ALICE_NOTE))
    };
    world.log.record(support, at(1)?).await?;
    let path = format!("{PERIOD}&via=session");

    let answer = get(&world.app, &path, Some("alice")).await?;
    assert_eq!(answer.actions(), ["note.updated"]);
    let entry = &answer.body["items"][0];
    assert_eq!(entry["actor"], json!({"kind": "self"}));
    assert_eq!(entry["via"], json!({"kind": "session"}));
    let other = get(&world.app, &path, Some("bob")).await?;
    assert_eq!(other.body, json!({"items": [], "nextCursor": null}));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_cursor_works_only_for_its_user_and_filters() -> TestResult {
    let world = world().await?;
    let first = get(&world.app, &format!("{PERIOD}&limit=4"), Some("alice")).await?;
    let cursor = first.body["nextCursor"].as_str().ok_or("next cursor")?;
    let next = format!("{PERIOD}&limit=4&cursor={cursor}");

    let rest = get(&world.app, &next, Some("alice")).await?;
    assert_eq!((first.actions().len(), rest.actions().len()), (4, 2));
    assert_eq!(rest.body["nextCursor"], Value::Null);
    for (caller, path) in [
        ("bob", next.clone()),
        ("alice", format!("{next}&action=note.updated")),
        ("alice", format!("{next}&via=session")),
    ] {
        let refused = get(&world.app, &path, Some(caller)).await?;
        assert_eq!(refused.refused(), (400, Some("validation_failed")));
        assert!(refused.body["error"]["details"]["cursor"].is_string());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn names_come_only_from_rows_of_the_caller() -> TestResult {
    let world = world().await?;
    let answer = get(&world.app, PERIOD, Some("alice")).await?;
    let vias: Vec<_> = answer.body["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item.get("via").cloned())
        .collect();
    let named = |kind, id, label, active| {
        Some(json!({"kind": kind, "id": id, "label": label, "active": active}))
    };
    assert_eq!(
        vias,
        [
            named("api_token", ALICE_TOKEN, "alice laptop", false),
            named("oauth_client", ALICE_AGENT, "Helper", true),
            named("oauth_client", ALICE_OLD_AGENT, "assistant", false),
            None,
            Some(json!({"kind": "api_token", "id": BOB_TOKEN})),
            Some(json!({"kind": "session"})),
        ]
    );
    assert_eq!(answer.body["items"][3]["actor"], json!({"kind": "support"}));
    let (admin, admin_token) = (ADMIN.to_string(), ADMIN_TOKEN.to_string());
    for private in [&admin, &admin_token, "admin laptop", "bob laptop", PREFIX] {
        assert!(!answer.text.contains(private), "{private}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erased_user_has_no_rows_left() -> TestResult {
    let world = world().await?;
    assert!(world.log.forget(FeedOwner::Account(ALICE)).await?);

    let answer = get(&world.app, PERIOD, Some("alice")).await?;
    assert_eq!(answer.body, json!({"items": [], "nextCursor": null}));
    let left: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT owner_id, (SELECT count(*) FROM baukit_activity_entries)
         FROM baukit_activity_feeds",
    )
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(left, [(BOB, 1)]);
    let other = get(&world.app, PERIOD, Some("bob")).await?;
    assert_eq!(other.actions(), ["note.deleted"]);
    Ok(())
}
