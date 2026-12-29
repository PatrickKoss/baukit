#![cfg(test)]
use std::{
    collections::BTreeSet,
    error::Error,
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

use baukit_audit::Via;
use baukit_auth::{
    Principal,
    access::{Caller, Permission},
    ask_first::AskFirstChange,
    client_grant::{
        CLIENT_GRANT_LIFETIME, ClientGrant, ClientGrantChange, ClientGrantError,
        ClientGrantService, ClientGrantStore, ClientGrantStoreError, DefaultPermissionError,
        LimitChange, MAX_CLIENT_GRANT_LIFETIME, MAX_CLIENT_ID_LENGTH, MAX_LISTED_CLIENT_GRANTS,
        PostgresClientGrantStore, erase_owner_client_grants,
    },
};
use baukit_core::clock::Clock;
use baukit_test::{InMemoryClientGrantStore, PostgresTestContainer};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::merged::migrations;

type TestError = Box<dyn Error + Send + Sync>;
type Grants<S> = ClientGrantService<S, FixedClock>;

const NOTES_READ: Permission = Permission::new("notes:read");
const NOTES_WRITE: Permission = Permission::new("notes:write");
const TAGS_READ: Permission = Permission::new("tags:read");
const DEFAULTS: &[Permission] = &[NOTES_READ, TAGS_READ];
const ISSUER: &str = "https://id.example";
const GATE: i64 = 53_007;
const CONCURRENT_CONTACTS: usize = 8;

#[derive(Clone, Copy)]
struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

fn instant() -> Timestamp {
    jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant")
}

fn service<S: ClientGrantStore>(store: S, now: Timestamp) -> Grants<S> {
    ClientGrantService::new(Arc::new(store), DEFAULTS)
        .expect("read permissions")
        .with_clock(FixedClock(now))
}

fn assistant() -> Principal {
    client("assistant")
}

fn client(client_id: &str) -> Principal {
    Principal::new("alice")
        .with_client(ISSUER, client_id)
        .with_scopes(["notes:read", "notes:write", "tags:read"])
}

fn change(permissions: &[Permission], now: Timestamp) -> ClientGrantChange {
    ClientGrantChange {
        label: Some("Work laptop".to_owned()),
        permissions: permissions
            .iter()
            .map(|permission| permission.as_str().to_owned())
            .collect(),
        expires_at: now + SignedDuration::from_hours(24),
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
    }
}

fn grant_id(caller: &Caller) -> Uuid {
    match caller.via() {
        Some(Via::OauthClient(id)) => id,
        other => panic!("expected an OAuth client, got {other:?}"),
    }
}

async fn only_grant<S: ClientGrantStore>(
    grants: &Grants<S>,
    owner_id: Uuid,
) -> Result<ClientGrant, TestError> {
    let mut listed = grants.list_for_owner(owner_id).await?;
    assert_eq!(listed.len(), 1);
    Ok(listed.remove(0))
}

#[tokio::test]
async fn a_new_client_gets_only_the_defaults_that_its_token_carries() -> Result<(), TestError> {
    let grants = service(InMemoryClientGrantStore::new(), instant());
    let owner_id = Uuid::now_v7();
    let principal = assistant().with_scopes(["notes:read", "notes:write"]);

    let caller = grants.caller(owner_id, &principal).await?;
    assert!(!caller.is_session());
    assert!(caller.may(NOTES_READ));
    assert!(!caller.may(NOTES_WRITE));
    assert!(!caller.may(TAGS_READ));

    let grant = only_grant(&grants, owner_id).await?;
    assert_eq!(grant.id, grant_id(&caller));
    assert_eq!(grant.permissions, BTreeSet::from(["notes:read".to_owned()]));
    assert_eq!(grant.expires_at, instant() + CLIENT_GRANT_LIFETIME);

    let wider = grants.caller(owner_id, &assistant()).await?;
    assert_eq!(grant_id(&wider), grant.id);
    assert!(!wider.may(TAGS_READ));
    Ok(())
}

#[tokio::test]
async fn an_own_client_starts_with_its_permissions_and_stays_revocable() -> Result<(), TestError> {
    const OWN: &[Permission] = &[NOTES_READ, NOTES_WRITE, Permission::new("notes:delete")];
    let store = Arc::new(InMemoryClientGrantStore::new());
    let grants = ClientGrantService::new(Arc::clone(&store), DEFAULTS)?
        .with_own_clients(["extension"], OWN)?
        .with_clock(FixedClock(instant()));
    let owner_id = Uuid::now_v7();
    let extension = client("extension");

    let caller = grants.caller(owner_id, &extension).await?;
    assert!(!caller.is_session());
    assert!(caller.may(NOTES_READ) && caller.may(NOTES_WRITE));
    assert!(!caller.may(Permission::new("notes:delete")));
    assert!(!caller.may(TAGS_READ));
    let assistant = grants.caller(owner_id, &assistant()).await?;
    assert!(!assistant.may(NOTES_WRITE));

    let id = grant_id(&caller);
    grants.revoke(owner_id, id).await?;
    assert!(matches!(
        grants.caller(owner_id, &extension).await,
        Err(ClientGrantError::Revoked)
    ));
    grants.reconnect(owner_id, id).await?;
    let again = grants.caller(owner_id, &extension).await?;
    assert_ne!(grant_id(&again), id);
    assert!(again.may(NOTES_WRITE));

    let id = grant_id(&assistant);
    grants.revoke(owner_id, id).await?;
    let reconnected = grants.reconnect(owner_id, id).await?;
    let defaults = ["notes:read", "tags:read"].map(str::to_owned);
    assert_eq!(reconnected.permissions, BTreeSet::from(defaults));
    Ok(())
}

#[tokio::test]
async fn each_own_client_starts_with_the_list_of_its_call() -> Result<(), TestError> {
    let grants = ClientGrantService::new(Arc::new(InMemoryClientGrantStore::new()), DEFAULTS)?
        .with_own_clients(["extension", "hub"], &[NOTES_READ])?
        .with_own_clients(["hub"], &[NOTES_READ, NOTES_WRITE])?;
    let owner_id = Uuid::now_v7();

    let extension = grants.caller(owner_id, &client("extension")).await?;
    assert!(extension.may(NOTES_READ) && !extension.may(NOTES_WRITE));
    let hub = grants.caller(owner_id, &client("hub")).await?;
    assert!(hub.may(NOTES_READ) && hub.may(NOTES_WRITE));
    Ok(())
}

#[test]
fn a_malformed_permission_of_an_own_client_is_refused() -> Result<(), TestError> {
    let malformed = Permission::new("product:library.write");
    let refused = ClientGrantService::new(Arc::new(InMemoryClientGrantStore::new()), DEFAULTS)?
        .with_own_clients(["extension"], &[NOTES_WRITE, malformed]);
    assert_eq!(
        refused.err(),
        Some(DefaultPermissionError::Malformed(malformed))
    );
    Ok(())
}

#[test]
fn only_read_permissions_can_be_defaults() {
    for refused in ["notes:write", "invites:send", "notes", "Notes:read"] {
        let permission = Permission::new(refused);
        let result = ClientGrantService::new(
            Arc::new(InMemoryClientGrantStore::new()),
            &[NOTES_READ, permission],
        );
        assert_eq!(
            result.err(),
            Some(DefaultPermissionError::NotRead(permission))
        );
    }
}

#[tokio::test]
async fn a_token_that_names_no_client_is_refused_and_leaves_no_row() -> Result<(), TestError> {
    let grants = service(InMemoryClientGrantStore::new(), instant());
    let owner_id = Uuid::now_v7();
    let too_long = "c".repeat(MAX_CLIENT_ID_LENGTH + 1);
    for principal in [
        Principal::new("alice").with_scopes(["notes:read"]),
        client(""),
        client("nul\0"),
        client(&too_long),
    ] {
        let refused = grants.caller(owner_id, &principal).await;
        assert!(matches!(refused, Err(ClientGrantError::UnidentifiedClient)));
    }
    assert!(grants.list_for_owner(owner_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_failing_store_refuses_a_client_but_not_a_session() -> Result<(), TestError> {
    let store = InMemoryClientGrantStore::new();
    store.fail_with(ClientGrantStoreError::new("down"));
    let grants = service(store, instant());
    let owner_id = Uuid::now_v7();
    assert!(matches!(
        grants.caller(owner_id, &assistant()).await,
        Err(ClientGrantError::Storage(_))
    ));
    let session = assistant().with_session();
    assert!(grants.caller(owner_id, &session).await?.is_session());
    Ok(())
}

#[tokio::test]
async fn a_change_is_checked_and_acts_on_the_next_request() -> Result<(), TestError> {
    let grants = service(InMemoryClientGrantStore::new(), instant());
    let owner_id = Uuid::now_v7();
    let id = grant_id(&grants.caller(owner_id, &assistant()).await?);
    let valid = change(&[NOTES_WRITE], instant());

    for label in ["  ", "a\0b", &"l".repeat(101)] {
        let label = Some(label.to_owned());
        let refused = ClientGrantChange {
            label,
            ..valid.clone()
        };
        assert!(matches!(
            grants.change(owner_id, id, refused).await,
            Err(ClientGrantError::InvalidLabel)
        ));
    }
    let too_many: BTreeSet<_> = (0..65).map(|index| format!("r{index}:read")).collect();
    for permissions in [BTreeSet::from(["notes:everything".to_owned()]), too_many] {
        let refused = ClientGrantChange {
            permissions,
            ..valid.clone()
        };
        assert!(matches!(
            grants.change(owner_id, id, refused).await,
            Err(ClientGrantError::InvalidPermissions)
        ));
    }
    let too_late = instant() + MAX_CLIENT_GRANT_LIFETIME + SignedDuration::from_secs(1);
    for expires_at in [instant() - SignedDuration::from_secs(1), too_late] {
        let refused = ClientGrantChange {
            expires_at,
            ..valid.clone()
        };
        assert!(matches!(
            grants.change(owner_id, id, refused).await,
            Err(ClientGrantError::InvalidExpiry)
        ));
    }

    let label = Some("  Work laptop ".to_owned());
    let changed = grants
        .change(owner_id, id, ClientGrantChange { label, ..valid })
        .await?;
    assert_eq!(changed.label.as_deref(), Some("Work laptop"));
    let caller = grants.caller(owner_id, &assistant()).await?;
    assert!(caller.may(NOTES_WRITE));
    assert!(!caller.may(NOTES_READ));
    Ok(())
}

#[tokio::test]
async fn a_change_keeps_the_limit_unless_it_names_one() -> Result<(), TestError> {
    let grants = service(InMemoryClientGrantStore::new(), instant());
    let owner_id = Uuid::now_v7();
    let id = grant_id(&grants.caller(owner_id, &assistant()).await?);
    let steps = [
        (r#"{}"#, None),
        (r#"{"limit":20}"#, NonZeroU32::new(20)),
        (r#"{}"#, NonZeroU32::new(20)),
        (r#"{"limit":5}"#, NonZeroU32::new(5)),
        (r#"{"limit":null}"#, None),
    ];
    for (body, expected) in steps {
        let request: LimitRequest = serde_json::from_str(body)?;
        let change = ClientGrantChange {
            ask_first: AskFirstChange::keep(),
            write_limit_per_day: request.limit,
            spend_limit_per_day: request.limit,
            ..change(&[NOTES_WRITE], instant())
        };
        let changed = grants.change(owner_id, id, change).await?;
        assert_eq!(changed.write_limit_per_day, expected, "{body}");
        assert_eq!(changed.spend_limit_per_day, expected, "{body}");
    }
    for body in [r#"{"limit":0}"#, r#"{"limit":-1}"#, r#"{"limit":"20"}"#] {
        assert!(
            serde_json::from_str::<LimitRequest>(body).is_err(),
            "{body}"
        );
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct LimitRequest {
    #[serde(default)]
    limit: LimitChange,
}

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE owners (id UUID PRIMARY KEY);
         ALTER TABLE client_grants
             ADD CONSTRAINT client_grants_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;",
    )
    .execute(&pool)
    .await?;
    Ok((fixture, pool))
}

async fn owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner_id = Uuid::now_v7();
    sqlx::query("INSERT INTO owners (id) VALUES ($1)")
        .bind(owner_id)
        .execute(pool)
        .await?;
    Ok(owner_id)
}

fn postgres(pool: &PgPool, now: Timestamp) -> Grants<PostgresClientGrantStore> {
    service(PostgresClientGrantStore::new(pool.clone()), now)
}

async fn row_count(pool: &PgPool) -> Result<i64, TestError> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM client_grants")
        .fetch_one(pool)
        .await?)
}

async fn hold_inserts(pool: &PgPool) -> Result<Transaction<'static, Postgres>, TestError> {
    sqlx::raw_sql(
        "CREATE FUNCTION hold_client_grant() RETURNS trigger AS $$
         BEGIN
             PERFORM pg_advisory_xact_lock_shared(53007);
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql;
         CREATE TRIGGER hold_client_grant BEFORE INSERT ON client_grants
             FOR EACH ROW EXECUTE FUNCTION hold_client_grant();",
    )
    .execute(pool)
    .await?;
    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(GATE)
        .execute(&mut *gate)
        .await?;
    Ok(gate)
}

async fn wait_for_held_inserts(pool: &PgPool, expected: usize) -> Result<(), TestError> {
    let expected = i64::try_from(expected)?;
    for _ in 0..2_000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks
             WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database())
               AND locktype = 'advisory' AND NOT granted AND objid = $1::bigint::oid",
        )
        .bind(GATE)
        .fetch_one(pool)
        .await?;
        if waiting == expected {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err(format!("{expected} inserts did not reach the gate").into())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoke_refuses_the_next_request_until_the_user_reconnects() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let user = postgres(&pool, instant());
    let server = postgres(&pool, instant());

    let first = grant_id(&server.caller(owner_id, &assistant()).await?);
    assert!(matches!(
        user.reconnect(owner_id, first).await,
        Err(ClientGrantError::NotFound)
    ));
    user.change(owner_id, first, change(&[NOTES_WRITE], instant()))
        .await?;
    assert!(
        server
            .caller(owner_id, &assistant())
            .await?
            .may(NOTES_WRITE)
    );

    user.revoke(owner_id, first).await?;
    for _ in 0..2 {
        assert!(matches!(
            server.caller(owner_id, &assistant()).await,
            Err(ClientGrantError::Revoked)
        ));
    }
    let refused = user
        .change(owner_id, first, change(&[NOTES_READ], instant()))
        .await;
    assert!(matches!(refused, Err(ClientGrantError::NotFound)));

    let renewed = user.reconnect(owner_id, first).await?;
    assert_ne!(renewed.id, first);
    assert_eq!(renewed.label.as_deref(), Some("Work laptop"));
    let caller = server.caller(owner_id, &assistant()).await?;
    assert_eq!(grant_id(&caller), renewed.id);
    assert!(caller.may(NOTES_READ));
    assert!(!caller.may(NOTES_WRITE));
    assert_eq!(only_grant(&user, owner_id).await?.id, renewed.id);
    assert!(matches!(
        user.reconnect(owner_id, first).await,
        Err(ClientGrantError::NotFound)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_expired_grant_stays_refused_until_the_user_reconnects() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let first = grant_id(
        &postgres(&pool, instant())
            .caller(owner_id, &assistant())
            .await?,
    );
    let later = postgres(&pool, instant() + CLIENT_GRANT_LIFETIME);
    assert!(matches!(
        later.caller(owner_id, &assistant()).await,
        Err(ClientGrantError::Expired)
    ));
    assert_ne!(later.reconnect(owner_id, first).await?.id, first);
    later.caller(owner_id, &assistant()).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_list_is_bounded_and_begins_with_the_active_grants() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let grants = postgres(&pool, instant());
    let active = grant_id(&grants.caller(owner_id, &assistant()).await?);
    sqlx::query(
        "INSERT INTO client_grants
             (id, owner_id, issuer, client_id, permissions, created_at, expires_at, revoked_at)
         SELECT gen_random_uuid(), owner_id, issuer, 'old-' || slot, permissions,
                created_at + INTERVAL '1 minute', expires_at, expires_at
         FROM client_grants, generate_series(1, $1) AS slot",
    )
    .bind(i64::try_from(MAX_LISTED_CLIENT_GRANTS)?)
    .execute(&pool)
    .await?;

    let listed = grants.list_for_owner(owner_id).await?;
    assert_eq!(listed.len(), MAX_LISTED_CLIENT_GRANTS);
    assert_eq!(listed[0].id, active);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_first_contacts_give_one_row() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let gate = hold_inserts(&pool).await?;
    let contacts: Vec<_> = (0..CONCURRENT_CONTACTS)
        .map(|_| {
            let grants = postgres(&pool, instant());
            tokio::spawn(async move { grants.caller(owner_id, &assistant()).await })
        })
        .collect();
    wait_for_held_inserts(&pool, CONCURRENT_CONTACTS).await?;
    gate.commit().await?;

    let mut ids = BTreeSet::new();
    for contact in contacts {
        ids.insert(grant_id(&contact.await??));
    }
    assert_eq!(ids.len(), 1);
    assert_eq!(row_count(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_late_first_contact_does_not_undo_a_revoke() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let grants = postgres(&pool, instant());
    let gate = hold_inserts(&pool).await?;
    let late = tokio::spawn({
        let grants = grants.clone();
        async move { grants.caller(owner_id, &assistant()).await }
    });
    wait_for_held_inserts(&pool, 1).await?;

    let mut connection = pool.acquire().await?;
    sqlx::raw_sql("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "INSERT INTO client_grants
             (id, owner_id, issuer, client_id, permissions, created_at, expires_at, revoked_at)
         VALUES ($1, $2, $3, 'assistant', '{notes:read}', now(), now() + interval '1 day', now())",
    )
    .bind(Uuid::now_v7())
    .bind(owner_id)
    .bind(ISSUER)
    .execute(&mut *connection)
    .await?;
    gate.commit().await?;

    assert!(matches!(late.await?, Err(ClientGrantError::Revoked)));
    assert_eq!(row_count(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_reconnects_give_one_current_grant() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let grants = postgres(&pool, instant());
    let first = grant_id(&grants.caller(owner_id, &assistant()).await?);
    grants.revoke(owner_id, first).await?;

    let gate = hold_inserts(&pool).await?;
    let reconnect = || {
        let grants = grants.clone();
        tokio::spawn(async move { grants.reconnect(owner_id, first).await })
    };
    let winner = reconnect();
    wait_for_held_inserts(&pool, 1).await?;
    let loser = reconnect();
    gate.commit().await?;

    let renewed = winner.await??;
    assert!(matches!(loser.await?, Err(ClientGrantError::NotFound)));
    assert_eq!(only_grant(&grants, owner_id).await?.id, renewed.id);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_owner_cannot_read_change_or_revoke_a_grant() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    let grants = postgres(&pool, instant());
    let id = grant_id(&grants.caller(alice, &assistant()).await?);
    let before = only_grant(&grants, alice).await?;

    assert!(grants.list_for_owner(bob).await?.is_empty());
    assert!(matches!(
        grants
            .change(bob, id, change(&[NOTES_WRITE], instant()))
            .await,
        Err(ClientGrantError::NotFound)
    ));
    assert!(matches!(
        grants.revoke(bob, id).await,
        Err(ClientGrantError::NotFound)
    ));
    let later = instant() + SignedDuration::from_hours(1);
    PostgresClientGrantStore::new(pool.clone())
        .touch_last_used(bob, id, later)
        .await?;
    assert_eq!(only_grant(&grants, alice).await?, before);

    assert_ne!(grant_id(&grants.caller(bob, &assistant()).await?), id);
    grants.revoke(alice, id).await?;
    assert!(matches!(
        grants.reconnect(bob, id).await,
        Err(ClientGrantError::NotFound)
    ));
    grants.caller(bob, &assistant()).await?;
    Ok(())
}

fn incompressible(length: usize) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    while text.len() < length {
        text.extend(
            Uuid::new_v4()
                .into_bytes()
                .into_iter()
                .enumerate()
                .filter(|(index, _)| !matches!(index, 6 | 8))
                .map(|(_, byte)| char::from(ALPHABET[usize::from(byte % 64)])),
        );
    }
    text.truncate(length);
    text
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_longest_client_id_and_issuer_fit_the_index() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let grants = postgres(&pool, instant());
    let issuer = incompressible(512);
    let shared = incompressible(MAX_CLIENT_ID_LENGTH - 1);
    let mut ids = BTreeSet::new();
    for last in ["a", "b"] {
        let principal = Principal::new("alice")
            .with_client(&issuer, format!("{shared}{last}"))
            .with_scopes(["notes:read"]);
        let id = grant_id(&grants.caller(owner_id, &principal).await?);
        assert_eq!(grant_id(&grants.caller(owner_id, &principal).await?), id);
        ids.insert(id);
    }
    assert_eq!(ids.len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn last_use_moves_forward_and_never_waits_for_a_held_row() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let hour = SignedDuration::from_hours(1);
    postgres(&pool, instant() + hour)
        .caller(owner_id, &assistant())
        .await?;
    let grants = postgres(&pool, instant());
    grants.caller(owner_id, &assistant()).await?;
    let grant = only_grant(&grants, owner_id).await?;
    assert_eq!(grant.last_used_at, Some(instant() + hour));

    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM client_grants WHERE id = $1 FOR SHARE")
        .bind(grant.id)
        .execute(&mut *held)
        .await?;
    let later = postgres(&pool, instant() + hour + hour);
    tokio::time::timeout(
        Duration::from_secs(20),
        later.caller(owner_id, &assistant()),
    )
    .await??;
    assert_eq!(only_grant(&grants, owner_id).await?, grant);
    held.commit().await?;
    later.caller(owner_id, &assistant()).await?;
    let used = only_grant(&grants, owner_id).await?.last_used_at;
    assert_eq!(used, Some(instant() + hour + hour));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_grant_limited_to_chosen_objects_is_refused() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let grants = postgres(&pool, instant());
    grants.caller(owner_id, &assistant()).await?;
    sqlx::query(r#"UPDATE client_grants SET resources = '{"notes": ["1"]}'"#)
        .execute(&pool)
        .await?;
    assert!(matches!(
        grants.caller(owner_id, &assistant()).await,
        Err(ClientGrantError::Storage(_))
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erased_account_keeps_no_grant_and_gets_no_new_one() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    let grants = postgres(&pool, instant());
    let id = grant_id(&grants.caller(alice, &assistant()).await?);
    grants.revoke(alice, id).await?;
    grants.reconnect(alice, id).await?;
    grants.caller(bob, &assistant()).await?;
    assert_eq!(erase_owner_client_grants(&pool, alice).await?, 2);
    assert_eq!(row_count(&pool).await?, 1);

    grants.caller(alice, &assistant()).await?;
    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(alice)
        .execute(&pool)
        .await?;
    assert_eq!(row_count(&pool).await?, 1);
    assert!(matches!(
        grants.caller(alice, &assistant()).await,
        Err(ClientGrantError::Storage(_))
    ));
    Ok(())
}
