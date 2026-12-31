use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{http::StatusCode, response::IntoResponse as _};
use baukit_audit::Via;
use baukit_auth::{
    ApiTokenService, NewApiToken, PostgresApiTokenStore, Principal,
    access::{Caller, NeededPermissions, Permission},
    ask_first::AskFirstChange,
    client_grant::{
        ClientGrantChange, ClientGrantService, LimitChange, OwnTokenRow, PostgresClientGrantStore,
        RecheckError, erase_owner_client_grants, recheck_credential, recheck_started_job,
    },
    erase_owner_api_tokens,
};
use baukit_core::clock::Clock;
use baukit_test::{
    InMemoryApiTokenStore, PostgresTestContainer, TraceCapture, assert_failure_logged_once,
    rejected_value_error,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::merged::migrations;

pub type TestError = Box<dyn Error + Send + Sync>;

pub const NOTES_READ: Permission = Permission::new("notes:read");
pub const NOTES_WRITE: Permission = Permission::new("notes:write");
const NOTES_DELETE: Permission = Permission::new("notes:delete");
pub const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
pub struct FixedClock(pub Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

pub fn instant() -> Timestamp {
    jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant")
}

pub fn assistant() -> Principal {
    Principal::new("alice")
        .with_client("https://id.example", "assistant")
        .with_scopes(["notes:read", "notes:write"])
}

pub fn client_id_of(caller: &Caller) -> Uuid {
    match caller.via() {
        Some(Via::OauthClient(id)) => id,
        other => panic!("expected an OAuth client, got {other:?}"),
    }
}

pub async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE owners (id UUID PRIMARY KEY);
         CREATE TABLE notes (
             id UUID PRIMARY KEY,
             owner_id UUID NOT NULL REFERENCES owners (id) ON DELETE CASCADE
         );
         ALTER TABLE client_grants ADD CONSTRAINT client_grants_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE api_tokens ADD CONSTRAINT api_tokens_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE credential_usage ADD CONSTRAINT credential_usage_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE spend_holds ADD CONSTRAINT spend_holds_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE pending_actions ADD CONSTRAINT pending_actions_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;",
    )
    .execute(&pool)
    .await?;
    Ok((fixture, pool))
}

pub async fn owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner_id = Uuid::now_v7();
    sqlx::query("INSERT INTO owners (id) VALUES ($1)")
        .bind(owner_id)
        .execute(pool)
        .await?;
    Ok(owner_id)
}

pub async fn insert_note(connection: &mut PgConnection, owner_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO notes (id, owner_id) VALUES ($1, $2)")
        .bind(Uuid::now_v7())
        .bind(owner_id)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn note_count(pool: &PgPool, owner_id: Uuid) -> Result<i64, TestError> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM notes WHERE owner_id = $1")
            .bind(owner_id)
            .fetch_one(pool)
            .await?,
    )
}

fn grants(pool: &PgPool) -> ClientGrantService<PostgresClientGrantStore, FixedClock> {
    ClientGrantService::new(
        Arc::new(PostgresClientGrantStore::new(pool.clone())),
        &[NOTES_READ],
    )
    .expect("read permissions")
    .with_clock(FixedClock(instant()))
}

fn tokens(pool: &PgPool) -> ApiTokenService<PostgresApiTokenStore> {
    ApiTokenService::new(Arc::new(PostgresApiTokenStore::new(pool.clone())))
}

fn change(permissions: &[Permission]) -> ClientGrantChange {
    ClientGrantChange {
        label: None,
        permissions: permissions
            .iter()
            .map(|permission| permission.as_str().to_owned())
            .collect(),
        expires_at: instant() + SignedDuration::from_hours(24),
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
    }
}

pub async fn writer(pool: &PgPool, owner_id: Uuid) -> Result<Caller, TestError> {
    let grants = grants(pool);
    let id = client_id_of(&grants.caller(owner_id, &assistant()).await?);
    grants
        .change(owner_id, id, change(&[NOTES_READ, NOTES_WRITE]))
        .await?;
    Ok(grants.caller(owner_id, &assistant()).await?)
}

pub async fn token_caller(
    pool: &PgPool,
    owner_id: Uuid,
) -> Result<(Caller, Uuid, String), TestError> {
    let expires_at = instant() + SignedDuration::from_hours(24);
    let issued = tokens(pool)
        .issue_at(
            owner_id,
            NewApiToken::new("CLI", ["notes:write"], expires_at),
            instant(),
        )
        .await?;
    let principal = Principal::from_api_token("alice", issued.token.clone());
    let caller = Caller::from_principal(&principal);
    Ok((caller, issued.token.id, issued.secret))
}

async fn write(
    pool: &PgPool,
    caller: &Caller,
    owner_id: Uuid,
    now: Timestamp,
) -> Result<(), RecheckError> {
    let mut transaction = pool.begin().await?;
    insert_note(&mut transaction, owner_id).await?;
    caller
        .recheck(&mut transaction, owner_id, &[NOTES_WRITE], &FixedClock(now))
        .await?;
    Ok(transaction.commit().await?)
}

fn missing(refused: Result<(), RecheckError>) -> Vec<String> {
    match refused {
        Err(RecheckError::GrantRequired(denial)) => denial.missing().to_vec(),
        other => panic!("expected a missing grant, got {other:?}"),
    }
}

pub async fn wait_for_blocked_update(pool: &PgPool) -> Result<(), TestError> {
    for _ in 0..2_000 {
        let is_blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0)",
        )
        .fetch_one(pool)
        .await?;
        if is_blocked {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err("the change did not wait for the write".into())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoke_between_check_and_write_gives_no_write() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let caller = writer(&pool, owner_id).await?;
    write(&pool, &caller, owner_id, instant()).await?;
    assert_eq!(note_count(&pool, owner_id).await?, 1);

    let grants = grants(&pool);
    let id = client_id_of(&caller);
    grants.revoke(owner_id, id).await?;
    let refused = write(&pool, &caller, owner_id, instant()).await;
    assert_eq!(missing(refused), Vec::<String>::new());

    let renewed = grants.reconnect(owner_id, id).await?;
    grants
        .change(owner_id, renewed.id, change(&[NOTES_WRITE]))
        .await?;
    let refused = write(&pool, &caller, owner_id, instant()).await;
    assert_eq!(missing(refused), Vec::<String>::new());
    assert_eq!(note_count(&pool, owner_id).await?, 1);

    let reconnected = grants.caller(owner_id, &assistant()).await?;
    write(&pool, &reconnected, owner_id, instant()).await?;
    assert_eq!(note_count(&pool, owner_id).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_permission_or_the_time_that_runs_out_before_the_write_gives_no_write()
-> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let caller = writer(&pool, owner_id).await?;
    let expiry = instant() + SignedDuration::from_hours(24);
    let refused = write(&pool, &caller, owner_id, expiry).await;
    assert_eq!(missing(refused), Vec::<String>::new());

    grants(&pool)
        .change(owner_id, client_id_of(&caller), change(&[NOTES_READ]))
        .await?;
    let refused = write(&pool, &caller, owner_id, instant()).await;
    assert_eq!(missing(refused), ["notes:write"]);
    assert_eq!(note_count(&pool, owner_id).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoke_waits_for_a_write_that_already_checked() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let caller = writer(&pool, owner_id).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;

    for (caller, needs_token) in [(caller, false), (token, true)] {
        let mut transaction = pool.begin().await?;
        insert_note(&mut transaction, owner_id).await?;
        caller
            .recheck(
                &mut transaction,
                owner_id,
                &[NOTES_WRITE],
                &FixedClock(instant()),
            )
            .await?;
        let revoking = {
            let (pool, grant) = (pool.clone(), caller.via());
            tokio::spawn(async move {
                match grant {
                    Some(Via::OauthClient(id)) => grants(&pool).revoke(owner_id, id).await.is_ok(),
                    _ => tokens(&pool)
                        .revoke_at(owner_id, token_id, instant())
                        .await
                        .is_ok(),
                }
            })
        };
        wait_for_blocked_update(&pool).await?;
        assert!(!revoking.is_finished());
        transaction.commit().await?;
        assert!(tokio::time::timeout(PATIENCE, revoking).await??);
        let refused = write(&pool, &caller, owner_id, instant()).await;
        assert_eq!(
            matches!(refused, Err(RecheckError::InactiveToken)),
            needs_token
        );
        assert!(refused.is_err());
    }
    assert_eq!(note_count(&pool, owner_id).await?, 2);
    Ok(())
}

pub async fn delete_notes(
    connection: &mut PgConnection,
    owner_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM notes WHERE owner_id = $1")
        .bind(owner_id)
        .execute(connection)
        .await?;
    Ok(())
}

async fn erase(pool: &PgPool, owner_id: Uuid) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT 1 FROM owners WHERE id = $1 FOR UPDATE")
        .bind(owner_id)
        .execute(&mut *transaction)
        .await?;
    delete_notes(&mut transaction, owner_id).await?;
    erase_owner_client_grants(&mut *transaction, owner_id).await?;
    erase_owner_api_tokens(&mut *transaction, owner_id).await?;
    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(owner_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_and_a_write_that_checks_its_credential_both_finish() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    for (has_token, inserts) in [(false, true), (false, false), (true, true), (true, false)] {
        let owner_id = owner(&pool).await?;
        let caller = if has_token {
            token_caller(&pool, owner_id).await?.0
        } else {
            writer(&pool, owner_id).await?
        };
        write(&pool, &caller, owner_id, instant()).await?;

        let mut transaction = pool.begin().await?;
        if inserts {
            insert_note(&mut transaction, owner_id).await?;
        } else {
            delete_notes(&mut transaction, owner_id).await?;
        }
        let erasing = {
            let pool = pool.clone();
            tokio::spawn(async move { erase(&pool, owner_id).await })
        };
        wait_for_blocked_update(&pool).await?;
        caller
            .recheck(
                &mut transaction,
                owner_id,
                &[NOTES_WRITE],
                &FixedClock(instant()),
            )
            .await?;
        transaction.commit().await?;
        tokio::time::timeout(PATIENCE, erasing).await???;
        assert_eq!(note_count(&pool, owner_id).await?, 0);
        assert!(write(&pool, &caller, owner_id, instant()).await.is_err());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_api_token_is_checked_again_and_never_waits_for_another_request() -> Result<(), TestError>
{
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (caller, token_id, secret) = token_caller(&pool, owner_id).await?;
    let expiry = instant() + SignedDuration::from_hours(24);
    assert!(matches!(
        write(&pool, &caller, owner_id, expiry).await,
        Err(RecheckError::InactiveToken)
    ));

    let mut transaction = pool.begin().await?;
    insert_note(&mut transaction, owner_id).await?;
    caller
        .recheck(
            &mut transaction,
            owner_id,
            &[NOTES_WRITE],
            &FixedClock(instant()),
        )
        .await?;
    let tokens = tokens(&pool);
    tokio::time::timeout(PATIENCE, tokens.verify_at(&secret, instant())).await??;
    transaction.commit().await?;
    tokens.verify_at(&secret, instant()).await?;
    let listed = tokens.list_for_owner(owner_id).await?;
    assert_eq!(listed[0].last_used_at, Some(instant()));

    tokens.revoke_at(owner_id, token_id, instant()).await?;
    assert!(matches!(
        write(&pool, &caller, owner_id, instant()).await,
        Err(RecheckError::InactiveToken)
    ));
    assert_eq!(note_count(&pool, owner_id).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_the_credential_of_the_same_account_and_right_passes() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    let client = writer(&pool, alice).await?;
    let (token, _, _) = token_caller(&pool, alice).await?;
    let clock = FixedClock(instant());
    let mut connection = pool.acquire().await?;

    for caller in [&client, &token] {
        caller
            .recheck(&mut connection, alice, &[NOTES_WRITE], &clock)
            .await?;
        assert!(
            caller
                .recheck(&mut connection, bob, &[NOTES_WRITE], &clock)
                .await
                .is_err()
        );
        let via = caller.via().ok_or("a stored credential")?;
        assert!(
            recheck_credential(&mut connection, alice, via, &[NOTES_DELETE], &clock)
                .await
                .is_err()
        );
    }
    let refused = client
        .recheck(&mut connection, alice, &[NOTES_DELETE], &clock)
        .await;
    assert_eq!(missing(refused), ["notes:delete"]);
    let introspected = client.clone().with_token_permissions(["notes:read"]);
    assert!(matches!(
        introspected
            .recheck(&mut connection, alice, &[NOTES_WRITE], &clock)
            .await,
        Err(RecheckError::PermissionDenied)
    ));

    let session = Caller::from_principal(&Principal::new("alice").with_session());
    session
        .recheck(&mut connection, alice, &[NOTES_DELETE], &clock)
        .await?;
    let no_grant = Caller::from_principal(&assistant());
    assert!(matches!(
        no_grant
            .recheck(&mut connection, alice, &[NOTES_WRITE], &clock)
            .await,
        Err(RecheckError::PermissionDenied)
    ));
    Ok(())
}

#[tokio::test]
async fn a_token_in_an_own_table_passes_only_while_its_row_allows_it() -> Result<(), TestError> {
    let later = instant() + SignedDuration::from_secs(1);
    let (_, tokens) = InMemoryApiTokenStore::with_service();
    let issued = tokens
        .issue_at(
            Uuid::now_v7(),
            NewApiToken::new("CLI", ["notes:read", "notes:write"], later),
            instant(),
        )
        .await?;
    let token = Caller::from_principal(&Principal::from_api_token("alice", issued.token));
    let clock = FixedClock(instant());
    let row = |permissions: &[&str], expires_at, is_revoked| {
        OwnTokenRow::new(permissions.iter().copied(), expires_at, is_revoked)
    };
    let check = |caller: &Caller, row: Option<OwnTokenRow>, needed| {
        caller.recheck_own_token(row.as_ref(), &[needed], &clock)
    };
    const ALL: &[&str] = &["notes:read", "notes:write", "notes:delete"];

    for expires_at in [None, Some(later)] {
        assert!(check(&token, Some(row(ALL, expires_at, false)), NOTES_WRITE).is_ok());
    }
    for ended in [
        None,
        Some(row(ALL, None, true)),
        Some(row(ALL, Some(instant()), false)),
    ] {
        let refused = check(&token, ended, NOTES_WRITE);
        assert!(matches!(refused, Err(RecheckError::InactiveToken)));
    }
    let session = Caller::from_principal(&Principal::new("alice").with_session());
    for (caller, permissions, needed) in [
        (&token, &["notes:read"][..], NOTES_WRITE),
        (&token, ALL, NOTES_DELETE),
        (&session, ALL, NOTES_WRITE),
    ] {
        let refused = check(caller, Some(row(permissions, None, false)), needed);
        assert!(matches!(refused, Err(RecheckError::PermissionDenied)));
    }
    Ok(())
}

#[test]
fn a_failed_check_answers_like_the_door() {
    for (error, status) in [
        (RecheckError::InactiveToken, StatusCode::UNAUTHORIZED),
        (RecheckError::PermissionDenied, StatusCode::FORBIDDEN),
        (
            RecheckError::Database(sqlx::Error::PoolClosed),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        assert_eq!(error.into_response().status(), status);
    }
}

#[test]
fn a_failed_recheck_logs_its_cause_once_and_without_the_value() {
    let value = "a private note";
    let capture = TraceCapture::install();
    let _response = RecheckError::Database(rejected_value_error(value)).into_response();
    assert_failure_logged_once(&capture, value);
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_started_job_needs_what_its_start_needed_and_what_is_allowed_now() -> Result<(), TestError>
{
    const ANY_START: &[Permission] = &[NOTES_WRITE, NOTES_DELETE];
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let client = writer(&pool, owner_id).await?;
    let (token, _, _) = token_caller(&pool, owner_id).await?;
    let clock = FixedClock(instant());
    let stored = |needed: &[Permission]| -> Result<Option<NeededPermissions>, TestError> {
        let names: Vec<_> = needed.iter().map(|needed| needed.as_str()).collect();
        Ok(Some(serde_json::from_value(serde_json::json!(names))?))
    };
    let (write, delete, nothing) = (
        stored(&[NOTES_WRITE])?,
        stored(&[NOTES_DELETE])?,
        stored(&[])?,
    );
    let mut connection = pool.acquire().await?;

    for caller in [&client, &token] {
        let via = caller.via().ok_or("a stored credential")?;
        for (needed, declared, is_allowed) in [
            (write.as_ref(), ANY_START, true),
            (delete.as_ref(), &[NOTES_WRITE][..], false),
            (nothing.as_ref(), &[NOTES_WRITE], false),
            (None, &[NOTES_WRITE], true),
            (None, ANY_START, false),
            (None, &[], false),
        ] {
            let checked = recheck_started_job(
                &mut connection,
                owner_id,
                via,
                needed,
                declared,
                &[],
                &clock,
            )
            .await;
            assert_eq!(checked.is_ok(), is_allowed, "{needed:?} {declared:?}");
        }
    }

    let via = client.via().ok_or("a stored credential")?;
    grants(&pool)
        .change(owner_id, client_id_of(&client), change(&[NOTES_READ]))
        .await?;
    let refused = recheck_started_job(
        &mut connection,
        owner_id,
        via,
        write.as_ref(),
        ANY_START,
        &[],
        &clock,
    )
    .await;
    assert_eq!(missing(refused), ["notes:write"]);
    Ok(())
}
