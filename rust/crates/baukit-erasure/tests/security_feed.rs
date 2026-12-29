//! Copies of security events in the activity feed, and what an erasure does to them.
use std::{collections::BTreeSet, error::Error, sync::Arc};

use baukit_audit::{
    ActivityFilter, ActivityLog as _, AuditAction, AuditChain, AuditEvents as _, AuditLog as _,
    Code, Confidential, ConfidentialRead, FeedOwner, PostgresActivityLog, PostgresAuditEvents,
    PostgresAuditLog, RecordedActor, TenantId, TransactionalAuditEvents as _, Via,
};
use baukit_auth::{
    ApiTokenService, NewApiToken, PostgresApiTokenStore,
    client_grant::{
        ClientGrantStore as _, NewClientGrant, POSTGRES_CLIENT_GRANTS_MIGRATION_SQL,
        PostgresClientGrantStore,
    },
    insert_api_token,
};
use baukit_core::pagination::PageParams;
use baukit_erasure::{
    ErasureService, FeedAuditEvents, FeedScope, IdentityRetention, NoAccountDeleter, PgUnitOfWork,
    PostgresErasureStore, ProductErasure, WriteFence, is_profile_erased, with_security_feed,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    postgres_database::{TestDatabase, database},
    write_scopes::someone_waits_for_a_lock,
};

const TENANT: &str = "feed-tenant";
const PAGE: u32 = 100;

type TestResult = Result<(), Box<dyn Error>>;
type Events = FeedAuditEvents<PostgresAuditEvents, PostgresActivityLog>;

struct FeedProduct {
    account: Uuid,
}

impl ProductErasure for FeedProduct {
    async fn erase(&self, work: &mut PgUnitOfWork, _subject: &str) -> Result<(), sqlx::Error> {
        let connection = work.connection();
        sqlx::query("DELETE FROM client_grants WHERE owner_id = $1")
            .bind(self.account)
            .execute(&mut *connection)
            .await?;
        sqlx::query("DELETE FROM baukit_activity_feeds WHERE owner_id = $1")
            .bind(self.account)
            .execute(connection)
            .await?;
        Ok(())
    }
}

struct Fixture {
    _database: TestDatabase,
    pool: PgPool,
    store: PostgresErasureStore,
    events: Events,
    feed: PostgresActivityLog,
    account: Uuid,
    subject: String,
    login: Timestamp,
}

async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let (guard, pool, store) = database().await?;
    for migration in [
        baukit_audit::POSTGRES_MIGRATION_SQL,
        baukit_audit::POSTGRES_ACTIVITY_MIGRATION_SQL,
        baukit_audit::POSTGRES_ACTIVITY_DECISIONS_MIGRATION_SQL,
        baukit_auth::POSTGRES_API_TOKENS_MIGRATION_SQL,
        POSTGRES_CLIENT_GRANTS_MIGRATION_SQL,
        baukit_auth::credential_usage::POSTGRES_CREDENTIAL_LIMITS_MIGRATION_SQL,
        baukit_auth::pending_action::POSTGRES_PENDING_ACTIONS_MIGRATION_SQL,
        baukit_auth::chosen_objects::POSTGRES_CHOSEN_OBJECTS_MIGRATION_SQL,
    ] {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    let account = Uuid::now_v7();
    let feed = PostgresActivityLog::new(pool.clone());
    let audit = PostgresAuditEvents::new(pool.clone(), TenantId::new(TENANT)?);
    Ok(Fixture {
        _database: guard,
        events: FeedAuditEvents::new(audit, feed.clone()),
        feed,
        store,
        pool,
        account,
        subject: account.to_string(),
        login: Timestamp::now() - SignedDuration::from_mins(5),
    })
}

type Line = (String, RecordedActor, Via, Option<Uuid>);

impl Fixture {
    fn scope(&self, via: Via) -> FeedScope {
        let fence = WriteFence::new(self.store.clone(), self.subject.clone(), Some(self.login));
        FeedScope::new(self.account, via, fence)
    }

    async fn feed(&self) -> Result<Vec<Line>, Box<dyn Error>> {
        let now = Timestamp::now();
        let filter = ActivityFilter::new(
            now - SignedDuration::from_hours(24),
            now + SignedDuration::from_hours(24),
        )?;
        let page = self
            .feed
            .list(
                FeedOwner::Account(self.account),
                &filter,
                &PageParams::default(),
            )
            .await?;
        Ok(page
            .items
            .into_iter()
            .map(|entry| {
                (
                    entry.action.as_str().to_owned(),
                    entry.actor,
                    entry.via,
                    entry.target_id,
                )
            })
            .collect())
    }

    async fn chain(&self) -> Result<Vec<String>, Box<dyn Error>> {
        let entries = PostgresAuditLog::new(self.pool.clone())
            .entries(&TenantId::new(TENANT)?, AuditChain::Main, 0, PAGE)
            .await?;
        Ok(entries.into_iter().map(|entry| entry.event_type).collect())
    }

    async fn erase(&self) -> TestResult {
        ErasureService::new(
            self.store.clone(),
            IdentityRetention::<NoAccountDeleter>::Retain,
        )?
        .erase(
            &self.subject,
            Some(self.login),
            "feed-erasure-key-01",
            &FeedProduct {
                account: self.account,
            },
        )
        .await?;
        Ok(())
    }

    async fn feeds(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM baukit_activity_feeds")
            .fetch_one(&self.pool)
            .await
    }
}

fn new_grant(owner_id: Uuid, client: &str, now: Timestamp) -> NewClientGrant {
    NewClientGrant {
        id: Uuid::now_v7(),
        owner_id,
        issuer: "https://issuer.example".to_owned(),
        client_id: client.to_owned(),
        permissions: BTreeSet::from(["notes:read".to_owned()]),
        created_at: now,
        expires_at: now + SignedDuration::from_hours(24),
    }
}

fn token_request(now: Timestamp) -> NewApiToken {
    NewApiToken::new("ci", ["notes:read"], now + SignedDuration::from_hours(24))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_token_and_its_two_entries_commit_or_roll_back_together() -> TestResult {
    let fixture = fixture().await?;
    let tokens = ApiTokenService::new(Arc::new(PostgresApiTokenStore::new(fixture.pool.clone())))
        .with_audit_events(fixture.events.clone());
    for committed in [false, true] {
        let (prepared, _secret) =
            tokens.prepare(fixture.account, token_request(Timestamp::now()))?;
        let mut transaction = fixture
            .store
            .begin_guarded_write(&fixture.subject, Some(fixture.login))
            .await?;
        let token = insert_api_token(&mut *transaction, &prepared).await?;
        with_security_feed(
            fixture.scope(Via::Session),
            tokens.record_created_in(&mut transaction, &fixture.subject, &token),
        )
        .await?;
        if !committed {
            transaction.rollback().await?;
            assert!(fixture.chain().await?.is_empty());
            assert_eq!(fixture.feeds().await?, 0);
            continue;
        }
        transaction.commit().await?;
        assert_eq!(fixture.chain().await?, ["api_token_created"]);
        assert_eq!(
            fixture.feed().await?,
            [(
                "api_token.created".to_owned(),
                RecordedActor::Owner,
                Via::Session,
                Some(token.id)
            )]
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_copy_after_the_erasure_does_not_bring_the_feed_back() -> TestResult {
    let fixture = fixture().await?;
    let permissions = BTreeSet::new();
    let created = |token_id| AuditAction::ApiTokenCreated {
        account: &fixture.subject,
        token_id,
        permissions: &permissions,
        ask_first: &permissions,
    };
    let record = |token_id| {
        with_security_feed(
            fixture.scope(Via::Session),
            fixture.events.record(created(token_id), Timestamp::now()),
        )
    };
    record(Uuid::from_u128(1)).await?;
    assert_eq!(fixture.feeds().await?, 1);

    fixture.erase().await?;
    record(Uuid::from_u128(2)).await?;

    assert_eq!(fixture.feeds().await?, 0);
    assert_eq!(fixture.chain().await?.len(), 2, "the chain keeps both");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_waits_for_an_open_copy_and_deletes_it() -> TestResult {
    let fixture = fixture().await?;
    let permissions = BTreeSet::new();
    let action = AuditAction::ApiTokenCreated {
        account: &fixture.subject,
        token_id: Uuid::from_u128(1),
        permissions: &permissions,
        ask_first: &permissions,
    };
    let mut transaction = fixture.pool.begin().await?;
    with_security_feed(
        fixture.scope(Via::Session),
        fixture
            .events
            .record_in(&mut transaction, action, Timestamp::now()),
    )
    .await?;
    let finish = async {
        someone_waits_for_a_lock(&fixture.pool).await?;
        transaction.commit().await.map_err(Box::<dyn Error>::from)
    };
    tokio::try_join!(fixture.erase(), finish)?;
    assert_eq!(fixture.feeds().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_product_write_and_an_erasure_of_the_same_row_both_finish() -> TestResult {
    let fixture = fixture().await?;
    let grant = PostgresClientGrantStore::new(fixture.pool.clone())
        .find_or_create(new_grant(fixture.account, "client-a", Timestamp::now()))
        .await?;
    let permissions = BTreeSet::new();
    let action = AuditAction::ApiTokenCreated {
        account: &fixture.subject,
        token_id: Uuid::from_u128(1),
        permissions: &permissions,
        ask_first: &permissions,
    };
    let write = with_security_feed(fixture.scope(Via::Session), async {
        let mut transaction = fixture.events.begin(&fixture.pool).await?;
        sqlx::query("UPDATE client_grants SET label = 'Laptop' WHERE owner_id = $1 AND id = $2")
            .bind(fixture.account)
            .bind(grant.id)
            .execute(&mut *transaction)
            .await?;
        let finish = async {
            someone_waits_for_a_lock(&fixture.pool).await?;
            fixture
                .events
                .record_in(&mut transaction, action, Timestamp::now())
                .await?;
            transaction.commit().await.map_err(Box::<dyn Error>::from)
        };
        tokio::try_join!(fixture.erase(), finish)
    });
    write.await?;
    assert_eq!(fixture.feeds().await?, 0);
    assert_eq!(fixture.chain().await?, ["api_token_created"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_client_grant_shows_in_the_feed_and_a_late_one_is_refused() -> TestResult {
    let fixture = fixture().await?;
    let grants = PostgresClientGrantStore::new(fixture.pool.clone())
        .with_audit_events(fixture.events.clone());
    let first = |client| new_grant(fixture.account, client, Timestamp::now());
    let grant = with_security_feed(
        fixture.scope(Via::Session),
        grants.find_or_create(first("client-a")),
    )
    .await?;
    let revoked = with_security_feed(
        fixture.scope(Via::Session),
        grants.revoke(fixture.account, grant.id, Timestamp::now()),
    )
    .await?;
    assert!(revoked);
    let line = |code: &str, via| (code.to_owned(), RecordedActor::Owner, via, Some(grant.id));
    assert_eq!(
        fixture.feed().await?,
        [
            line("client_grant.revoked", Via::Session),
            line("client_grant.created", Via::OauthClient(grant.id)),
        ]
    );

    fixture.erase().await?;
    let late = with_security_feed(
        fixture.scope(Via::Session),
        grants.find_or_create(first("client-b")),
    )
    .await;
    let late = late.err().ok_or("the erased account got a grant")?;
    assert!(is_profile_erased(&late), "{late:?}");
    let tokens = ApiTokenService::new(Arc::new(
        PostgresApiTokenStore::new(fixture.pool.clone()).with_audit_events(fixture.events.clone()),
    ));
    let late = with_security_feed(
        fixture.scope(Via::Session),
        tokens.revoke(fixture.account, Uuid::from_u128(1)),
    )
    .await;
    let late = late.err().ok_or("the erased account revoked a token")?;
    assert!(is_profile_erased(&late), "{late:?}");
    assert_eq!(fixture.feeds().await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_affected_user_sees_that_support_opened_the_data() -> TestResult {
    let fixture = fixture().await?;
    let (table, purpose) = (Code::new("drawing")?, Code::new("support_request")?);
    let read = ConfidentialRead {
        actor: Some("operator"),
        table: &table,
        record_id: Uuid::from_u128(9),
        purpose: &purpose,
    };
    let value = with_security_feed(
        fixture.scope(Via::Session),
        Confidential::new(7).reveal(&fixture.events, read, Timestamp::now()),
    )
    .await?;
    assert_eq!(value, 7);
    assert_eq!(fixture.chain().await?, ["confidential_read"]);
    assert_eq!(
        fixture.feed().await?,
        [(
            "data.opened".to_owned(),
            RecordedActor::Support,
            Via::System,
            None
        )]
    );

    Confidential::new(7)
        .reveal(&fixture.events, read, Timestamp::now())
        .await?;
    assert_eq!(fixture.feed().await?.len(), 1, "no copy outside a scope");
    assert_eq!(fixture.chain().await?.len(), 2);
    Ok(())
}
