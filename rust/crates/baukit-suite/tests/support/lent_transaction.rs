//! A product call ends the transaction it was lent and still returns `Ok`.
use super::*;

use std::{
    pin::pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, Waker},
};

use baukit_erasure::{ErasureService, IdentityRetention, NoAccountDeleter, PostgresErasureStore};
use sqlx::{Connection as _, PgConnection};

const SUBJECT: &str = "lent-subject";
const ERASURE_KEY: &str = "suite-lent-erasure-01";

/// Ends a transaction once, through a nested `begin` that a timeout dropped before its answer.
#[derive(Default)]
pub(super) struct Ending(AtomicBool);

impl Ending {
    pub(super) fn arm(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub(super) fn end(&self, connection: &mut PgConnection) {
        if self.0.swap(false, Ordering::SeqCst) {
            let mut context = Context::from_waker(Waker::noop());
            while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
                assert!(answered.is_ok());
            }
        }
    }
}

fn armed() -> Ending {
    let ending = Ending::default();
    ending.arm();
    ending
}

async fn count(pool: &PgPool, table: &'static str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
}

#[derive(Default)]
struct EndingApplier {
    in_lock: Ending,
    in_apply: Ending,
}

impl SuiteEventApplier for EndingApplier {
    async fn lock_owner(&self, tx: &mut PgConnection, _: Uuid) -> Result<(), SuiteStoreError> {
        self.in_lock.end(tx);
        Ok(())
    }

    async fn apply(
        &self,
        tx: &mut PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> Result<AppliedOutcome, SuiteStoreError> {
        let outcome = Applier::default().apply(tx, event).await?;
        self.in_apply.end(tx);
        Ok(outcome)
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_is_applied_on_resend_when_the_applier_ended_its_transaction() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    let key = secret(&db.pool, &link).await;
    let applier = Arc::new(EndingApplier::default());
    let app = common::app_with_suite(
        &db.pool,
        module(&db.pool, context, Arc::<EndingApplier>::clone(&applier)),
    );
    for (applied, hook) in [&applier.in_lock, &applier.in_apply]
        .into_iter()
        .enumerate()
    {
        let before = i64::try_from(applied)?;
        let mut event = activity(12, Some(3)).envelope("remote", "beta");
        event.event_type = "beta.activity.completed".into();
        hook.arm();
        let (status, body, _) = signed_route(&app, link.id, &event, &key, false).await?;
        let stored = (
            count(&db.pool, "suite_inbound_events").await?,
            count(&db.pool, "applied_events").await?,
        );
        assert_eq!(stored, (before, before), "answered {status} {body}");
        assert!(status.is_server_error(), "{status} {body}");

        let (status, body, _) = signed_route(&app, link.id, &event, &key, false).await?;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["outcome"], "granted");
        assert_eq!(count(&db.pool, "applied_events").await?, before + 1);
    }
    Ok(())
}

async fn past_activity(pool: &PgPool, owner: Uuid) -> TestResult {
    let event = activity(5, None);
    sqlx::query("INSERT INTO history_events(owner_id,event_type,natural_key,occurred_at,payload) VALUES($1,$2,$3,$4,$5)")
        .bind(owner)
        .bind(&event.event_type)
        .bind(&event.natural_key)
        .bind(event.occurred_at.to_sqlx())
        .bind(Value::Object(event.payload))
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn no_link_or_replay_is_stored_when_the_replay_source_ended_its_transaction() -> TestResult {
    let (db, mut context, owner) = authorizer_fixture().await?;
    let history = Arc::new(History::default());
    Arc::get_mut(&mut context).expect("unique context").replay = Arc::<History>::clone(&history);
    past_activity(&db.pool, owner).await?;
    let links = SuiteLinkService::new(Arc::clone(&context));

    history.ending.arm();
    let refused = exchange_link(&links, owner, None, None).await;
    let refused = refused
        .map(|(link, _)| link.id)
        .map_err(|error| error.to_string());
    let stored = (
        count(&db.pool, "suite_links").await?,
        count(&db.pool, "job_outbox").await?,
    );
    assert_eq!(stored, (0, 0), "answered {refused:?}");
    assert!(refused.is_err(), "{refused:?}");
    let (link, _) = exchange_link(&links, owner, None, None).await?;
    assert_eq!(count(&db.pool, "job_outbox").await?, 1);

    sqlx::query("UPDATE suite_links SET last_replay_at=NULL WHERE id=$1")
        .bind(link.id)
        .execute(&db.pool)
        .await?;
    let delivery = SuiteDeliveryService::new(context);
    let now = Timestamp::now();
    let since =
        now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date() - SignedDuration::from_hours(24);
    history.ending.arm();
    let refused = delivery.replay(owner, link.id, since, now).await;
    assert_eq!(
        count(&db.pool, "job_outbox").await?,
        1,
        "answered {refused:?}"
    );
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(delivery.replay(owner, link.id, since, now).await?, 1);
    assert_eq!(count(&db.pool, "job_outbox").await?, 2);
    Ok(())
}

struct EndingIdentities {
    inner: Identities,
    ending: Ending,
}

impl SuiteIdentitySource for EndingIdentities {
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        self.inner.identity(owner).await
    }

    async fn identity_in_transaction(
        &self,
        connection: &mut PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        let identity = self
            .inner
            .identity_in_transaction(connection, owner)
            .await?;
        self.ending.end(connection);
        Ok(identity)
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn no_event_is_queued_when_the_identity_source_ended_the_transaction() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let links = SuiteLinkService::new(Arc::clone(&context));
    exchange_link(&links, owner, None, None).await?;
    let outbox = PostgresSuiteEventOutbox::new(
        db.pool.clone(),
        Arc::clone(&context.registry),
        Arc::clone(&context.catalog),
        Arc::new(EndingIdentities {
            inner: Identities(db.pool.clone()),
            ending: armed(),
        }),
        true,
    );
    let events = [activity(5, None)];
    let mut transaction = db.pool.begin().await?;
    let queued = outbox
        .enqueue_in_transaction(&mut transaction, owner, &events)
        .await;
    drop(transaction);
    assert_eq!(
        count(&db.pool, "job_outbox").await?,
        0,
        "answered {queued:?}"
    );
    assert!(queued.is_err(), "{queued:?}");

    let mut transaction = db.pool.begin().await?;
    let queued = outbox
        .enqueue_in_transaction(&mut transaction, owner, &events)
        .await?;
    transaction.commit().await?;
    assert_eq!(queued, 1);
    assert_eq!(count(&db.pool, "job_outbox").await?, 1);
    Ok(())
}

struct EndingOwner {
    owner: Uuid,
    in_lookup: Ending,
    in_lock: Ending,
}

impl SuiteErasureOwnerLookup for EndingOwner {
    async fn owner(&self, _: &str) -> Result<Option<Uuid>, sqlx::Error> {
        Ok(Some(self.owner))
    }

    async fn owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        _: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        self.in_lookup.end(connection);
        Ok(Some(self.owner))
    }

    async fn lock_owner_in_transaction(
        &self,
        connection: &mut PgConnection,
        _: Uuid,
    ) -> Result<(), sqlx::Error> {
        self.in_lock.end(connection);
        Ok(())
    }
}

struct NoProductRows;

impl baukit_erasure::ProductErasure for NoProductRows {
    async fn erase(
        &self,
        _: &mut baukit_erasure::PgUnitOfWork,
        _: &str,
    ) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn links_stay_when_the_owner_lookup_ended_the_erasure() -> TestResult {
    for (in_lookup, in_lock) in [(armed(), Ending::default()), (Ending::default(), armed())] {
        let (db, context, owner) = authorizer_fixture().await?;
        for migration in [
            baukit_erasure::POSTGRES_MIGRATION_SQL,
            baukit_erasure::POSTGRES_REONBOARDING_MIGRATION_SQL,
            baukit_credential_vault::managed::DATA_KEYS_MIGRATION_SQL,
            baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&db.pool).await?;
        }
        exchange_link(&SuiteLinkService::new(context), owner, None, None).await?;
        let keys = baukit_erasure::test_support::started_hash_keys(&db.pool).await?;
        let service = ErasureService::new(
            PostgresErasureStore::new(db.pool.clone(), keys),
            IdentityRetention::<NoAccountDeleter>::Retain,
        )?;
        let product = PostgresSuiteErasure::new(
            PostgresSuiteLinkStore::new(db.pool.clone()),
            Arc::new(EndingOwner {
                owner,
                in_lookup,
                in_lock,
            }),
            Arc::new(NoProductRows),
        );
        let refused = service.erase(SUBJECT, None, ERASURE_KEY, &product).await;
        assert_eq!(
            count(&db.pool, "suite_links").await?,
            1,
            "answered {refused:?}"
        );
        assert!(refused.is_err(), "{refused:?}");
        service.erase(SUBJECT, None, ERASURE_KEY, &product).await?;
        assert_eq!(count(&db.pool, "suite_links").await?, 0);
    }
    Ok(())
}
