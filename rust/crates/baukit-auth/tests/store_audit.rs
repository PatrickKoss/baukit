#![cfg(test)]
//! The audit entries that the PostgreSQL stores of client grants and API tokens write with each change.
use std::{collections::BTreeSet, error::Error, sync::Arc};

use baukit_audit::{
    AuditAction, AuditChain, AuditError, AuditEvent, AuditEvents, AuditLog as _, Code, GrantChange,
    PostgresAuditEvents, PostgresAuditLog, TenantId, TransactionalAuditEvents,
};
use baukit_auth::{
    ApiTokenAuditAccount, ApiTokenError, ApiTokenService, ApiTokenStoreError, NewApiToken,
    PostgresApiTokenStore, Principal,
    access::Permission,
    ask_first::AskFirstChange,
    client_grant::{
        ClientGrantChange, ClientGrantError, ClientGrantService, LimitChange,
        PostgresClientGrantStore,
    },
};
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::merged::migrations;

type TestError = Box<dyn Error + Send + Sync>;

const DEFAULTS: &[Permission] = &[Permission::new("notes:read")];
const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();
const PAGE: u32 = 100;
const CONCURRENT_CONTACTS: usize = 6;

#[derive(Clone, Copy, Debug)]
struct SubjectOfOwner;

impl ApiTokenAuditAccount for SubjectOfOwner {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        Ok(format!("subject-{owner_id}"))
    }
}

#[derive(Clone, Copy, Debug)]
enum Broken {
    Fails,
    EndsTheTransaction,
}

impl AuditEvents for Broken {
    async fn record(&self, _action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
        Err(AuditError::InvalidInput("refused"))
    }
}

impl TransactionalAuditEvents for Broken {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        _action: AuditAction<'_>,
        _at: Timestamp,
    ) -> Result<(), AuditError> {
        match self {
            Self::Fails => Err(AuditError::InvalidInput("refused")),
            Self::EndsTheTransaction => {
                sqlx::raw_sql("ROLLBACK").execute(connection).await?;
                Ok(())
            }
        }
    }
}

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    std::fs::write(
        migrations.path().join("0100_baukit_audit.sql"),
        baukit_audit::POSTGRES_MIGRATION_SQL,
    )?;
    let container = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    Ok((container, pool))
}

fn tenant() -> Result<TenantId, AuditError> {
    TenantId::new("notes")
}

fn audited(
    pool: &PgPool,
) -> Result<
    ClientGrantService<PostgresClientGrantStore<PostgresAuditEvents, SubjectOfOwner>>,
    TestError,
> {
    let store = PostgresClientGrantStore::new(pool.clone())
        .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant()?))
        .with_audit_account(SubjectOfOwner);
    Ok(ClientGrantService::new(Arc::new(store), DEFAULTS)?.with_ask_first(&[NOTES_DELETE]))
}

fn assistant() -> Principal {
    Principal::new("alice")
        .with_client("https://id.example", "assistant")
        .with_scopes(["notes:read", "notes:write"])
}

fn wider() -> ClientGrantChange {
    ClientGrantChange {
        label: Some("Work laptop".to_owned()),
        permissions: ["notes:write", "notes:read", "notes:delete"]
            .map(str::to_owned)
            .into(),
        expires_at: Timestamp::now() + SignedDuration::from_hours(24),
        ask_first: AskFirstChange::set([NOTES_DELETE.as_str()]),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
    }
}

type Recorded = (Uuid, GrantChange, Vec<String>, Vec<String>);

fn names(codes: &BTreeSet<Code>) -> Vec<String> {
    codes.iter().map(|code| code.as_str().to_owned()).collect()
}

async fn recorded(pool: &PgPool) -> Result<Vec<Recorded>, TestError> {
    let entries = PostgresAuditLog::new(pool.clone())
        .entries(&tenant()?, AuditChain::Main, 0, PAGE)
        .await?;
    entries
        .iter()
        .map(|entry| match entry.event() {
            Some(AuditEvent::ClientGrantChanged {
                grant_id,
                change,
                permissions,
                ask_first: Some(ask_first),
                ..
            }) => Ok((grant_id, change, names(&permissions), names(&ask_first))),
            other => Err(format!("unexpected entry {other:?}").into()),
        })
        .collect()
}

async fn stored_grants(pool: &PgPool) -> Result<i64, TestError> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM client_grants")
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn each_change_of_a_grant_gives_one_entry() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let grants = audited(&pool)?;
    let owner_id = Uuid::now_v7();

    for _ in 0..2 {
        grants.caller(owner_id, &assistant()).await?;
    }
    let first = grants.list_for_owner(owner_id).await?[0].id;
    grants.change(owner_id, first, wider()).await?;
    grants.revoke(owner_id, first).await?;
    let second = grants.reconnect(owner_id, first).await?.id;

    let stranger = Uuid::now_v7();
    for refused in [
        grants.change(stranger, second, wider()).await.map(drop),
        grants.revoke(stranger, second).await,
        grants.revoke(owner_id, first).await,
        grants.reconnect(owner_id, second).await.map(drop),
    ] {
        assert!(matches!(refused, Err(ClientGrantError::NotFound)));
    }

    let read = vec!["notes:read".to_owned()];
    let every = ["notes:delete", "notes:read", "notes:write"]
        .map(str::to_owned)
        .to_vec();
    assert_eq!(
        recorded(&pool).await?,
        [
            (first, GrantChange::Created, read.clone(), Vec::new()),
            (
                first,
                GrantChange::Changed,
                every,
                vec!["notes:delete".to_owned()]
            ),
            (first, GrantChange::Revoked, Vec::new(), Vec::new()),
            (second, GrantChange::Reconnected, read, Vec::new()),
        ]
    );
    let accounts: Vec<String> = sqlx::query_scalar("SELECT external_id FROM baukit_audit_subjects")
        .fetch_all(&pool)
        .await?;
    assert_eq!(accounts, [format!("subject-{owner_id}")]);
    let named: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_audit_entries WHERE payload::text LIKE '%laptop%'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(named, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_first_requests_give_one_entry() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = Uuid::now_v7();
    let contacts: Vec<_> = (0..CONCURRENT_CONTACTS)
        .map(|_| {
            let grants = audited(&pool)?;
            Ok(tokio::spawn(async move {
                grants.caller(owner_id, &assistant()).await
            }))
        })
        .collect::<Result<_, TestError>>()?;
    for contact in contacts {
        contact.await??;
    }
    assert_eq!(recorded(&pool).await?.len(), 1);
    assert_eq!(stored_grants(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_change_without_its_entry_does_not_stay() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let grants = audited(&pool)?;
    let owner_id = Uuid::now_v7();
    grants.caller(owner_id, &assistant()).await?;
    let before = grants.list_for_owner(owner_id).await?;
    let id = before[0].id;

    for broken in [Broken::Fails, Broken::EndsTheTransaction] {
        let store = PostgresClientGrantStore::new(pool.clone()).with_audit_events(broken);
        let unrecorded =
            ClientGrantService::new(Arc::new(store), DEFAULTS)?.with_ask_first(&[NOTES_DELETE]);
        for failed in [
            unrecorded
                .caller(Uuid::now_v7(), &assistant())
                .await
                .map(drop),
            unrecorded.change(owner_id, id, wider()).await.map(drop),
            unrecorded.revoke(owner_id, id).await,
        ] {
            assert!(matches!(failed, Err(ClientGrantError::Storage(_))));
        }
    }

    assert_eq!(grants.list_for_owner(owner_id).await?, before);
    assert_eq!(stored_grants(&pool).await?, 1);
    assert_eq!(recorded(&pool).await?.len(), 1);
    Ok(())
}

fn token_request() -> NewApiToken {
    let expires_at = Timestamp::now() + SignedDuration::from_hours(24);
    NewApiToken::new("ci", ["notes:read"], expires_at)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn each_change_of_a_token_commits_with_its_entry_or_not_at_all() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let store = PostgresApiTokenStore::new(pool.clone())
        .with_audit_events(PostgresAuditEvents::new(pool.clone(), tenant()?))
        .with_audit_account(SubjectOfOwner);
    let tokens = ApiTokenService::new(Arc::new(store));
    let owner_id = Uuid::now_v7();
    let kept = tokens.issue(owner_id, token_request()).await?.token;

    for broken in [Broken::Fails, Broken::EndsTheTransaction] {
        let store = PostgresApiTokenStore::new(pool.clone()).with_audit_events(broken);
        let unrecorded = ApiTokenService::new(Arc::new(store));
        for failed in [
            unrecorded.issue(owner_id, token_request()).await.map(drop),
            unrecorded.revoke(owner_id, kept.id).await,
        ] {
            assert!(matches!(failed, Err(ApiTokenError::Storage(_))));
        }
    }
    assert_eq!(tokens.list_for_owner(owner_id).await?, vec![kept.clone()]);

    let foreign = tokens.revoke(Uuid::now_v7(), kept.id).await;
    assert!(matches!(foreign, Err(ApiTokenError::NotFound)));
    tokens.revoke(owner_id, kept.id).await?;

    let entries = PostgresAuditLog::new(pool.clone())
        .entries(&tenant()?, AuditChain::Main, 0, PAGE)
        .await?;
    let changes: Vec<_> = entries.iter().filter_map(|entry| entry.event()).collect();
    assert_eq!(changes.len(), 2);
    assert!(matches!(
        &changes[0],
        AuditEvent::ApiTokenCreated { token_id, .. } if *token_id == kept.id
    ));
    assert!(matches!(
        &changes[1],
        AuditEvent::ApiTokenRevoked { token_id, .. } if *token_id == kept.id
    ));
    let accounts: Vec<String> = sqlx::query_scalar("SELECT external_id FROM baukit_audit_subjects")
        .fetch_all(&pool)
        .await?;
    assert_eq!(accounts, [format!("subject-{owner_id}")]);
    Ok(())
}
