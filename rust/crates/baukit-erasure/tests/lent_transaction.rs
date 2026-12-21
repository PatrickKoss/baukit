//! A product or audit call ends the transaction it was lent and still returns `Ok`.
use crate::{
    cassette_erasure::{capture_in, record},
    postgres_database::database,
    profiles_product,
};

use std::{
    error::Error,
    pin::pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, Waker},
};

use baukit_audit::{
    AuditAction, AuditError, AuditEvents, NoAuditEvents, RecordingAuditEvents,
    TransactionalAuditEvents,
};
use baukit_erasure::{
    CassetteErasure, ErasureService, ErasureState, IdentityRetention, NoAccountDeleter,
    PgUnitOfWork, PostgresErasureStore, ProductErasure,
};
use jiff::Timestamp;
use sqlx::{Connection as _, PgConnection, PgPool};

type TestResult = Result<(), Box<dyn Error>>;

const SUBJECT: &str = "alice";
const KEY: &str = "lent-transaction-key-01";

/// Drops a nested `begin` before its answer, as a timeout does. sqlx then rolls back twice.
fn end_lent_transaction(connection: &mut PgConnection) {
    let mut context = Context::from_waker(Waker::noop());
    while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
        assert!(answered.is_ok());
    }
}

/// Ends the transaction on its first call only.
struct Once(AtomicBool);

impl Once {
    fn new() -> Self {
        Self(AtomicBool::new(true))
    }

    fn end(&self, connection: &mut PgConnection) {
        if self.0.swap(false, Ordering::SeqCst) {
            end_lent_transaction(connection);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Hook {
    Erase,
    FurtherSubjects,
}

struct Ending {
    hook: Hook,
    once: Once,
}

impl Ending {
    fn in_hook(hook: Hook) -> Self {
        Self {
            hook,
            once: Once::new(),
        }
    }
}

impl ProductErasure for Ending {
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        profiles_product::Product.erase(work, subject).await?;
        if self.hook == Hook::Erase {
            self.once.end(work.connection());
        }
        Ok(())
    }

    async fn further_subjects(
        &self,
        work: &mut PgUnitOfWork,
        _: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        if self.hook == Hook::FurtherSubjects {
            self.once.end(work.connection());
        }
        Ok(Vec::new())
    }
}

struct EndingAudit {
    inner: RecordingAuditEvents,
    once: Once,
}

impl EndingAudit {
    fn new() -> Self {
        Self {
            inner: RecordingAuditEvents::new(),
            once: Once::new(),
        }
    }
}

impl AuditEvents for EndingAudit {
    async fn record(&self, action: AuditAction<'_>, at: Timestamp) -> Result<(), AuditError> {
        self.inner.record(action, at).await
    }
}

impl TransactionalAuditEvents for EndingAudit {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        self.once.end(connection);
        self.inner.record_in(connection, action, at).await
    }
}

/// The states of all recorded erasures, the fences and the profile rows of the subject.
async fn stored(pool: &PgPool) -> Result<(Vec<String>, i64, i64), sqlx::Error> {
    let states = sqlx::query_scalar("SELECT state FROM erasure_operations")
        .fetch_all(pool)
        .await?;
    let fences = sqlx::query_scalar("SELECT count(*) FROM erasure_fences")
        .fetch_one(pool)
        .await?;
    let profiles = sqlx::query_scalar("SELECT count(*) FROM profiles WHERE subject = $1")
        .bind(SUBJECT)
        .fetch_one(pool)
        .await?;
    Ok((states, fences, profiles))
}

fn untouched() -> (Vec<String>, i64, i64) {
    (Vec::new(), 0, 1)
}

fn erased() -> (Vec<String>, i64, i64) {
    (vec!["completed".to_owned()], 1, 0)
}

/// The first erasure must fail and record nothing, and the same request must work afterwards.
async fn check_erase<A: TransactionalAuditEvents + 'static>(
    pool: &PgPool,
    service: &ErasureService<NoAccountDeleter, A, PostgresErasureStore>,
    product: &impl ProductErasure,
) -> TestResult {
    let first = service.erase(SUBJECT, None, KEY, product).await;
    assert_eq!(stored(pool).await?, untouched(), "answered {first:?}");
    assert!(first.is_err(), "{first:?}");
    let second = service.erase(SUBJECT, None, KEY, product).await?;
    assert_eq!(second.status, ErasureState::Completed);
    assert_eq!(stored(pool).await?, erased());
    Ok(())
}

fn service(
    store: PostgresErasureStore,
) -> Result<ErasureService<NoAccountDeleter, NoAuditEvents>, baukit_erasure::ErasureError> {
    ErasureService::new(store, IdentityRetention::Retain)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_is_not_recorded_when_the_product_ended_its_transaction() -> TestResult {
    for hook in [Hook::Erase, Hook::FurtherSubjects] {
        let (_container, pool, store) = database().await?;
        check_erase(&pool, &service(store)?, &Ending::in_hook(hook)).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_is_not_recorded_when_the_audit_sink_ended_its_transaction() -> TestResult {
    let (_container, pool, store) = database().await?;
    let service = service(store)?.with_audit_events(EndingAudit::new());
    check_erase(&pool, &service, &profiles_product::Product).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_operator_fence_fails_when_the_audit_sink_ended_its_transaction() -> TestResult {
    let (_container, pool, store) = database().await?;
    let service = service(store)?.with_audit_events(EndingAudit::new());
    let mut transaction = pool.begin().await?;
    let first = service
        .fence_as_operator_in_transaction(&mut transaction, SUBJECT)
        .await;
    drop(transaction);
    assert_eq!(stored(&pool).await?, untouched(), "answered {first:?}");
    assert!(first.is_err(), "{first:?}");

    let mut transaction = pool.begin().await?;
    service
        .fence_as_operator_in_transaction(&mut transaction, SUBJECT)
        .await?;
    transaction.commit().await?;
    assert_eq!(stored(&pool).await?, (vec!["completed".to_owned()], 1, 1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn cassettes_stay_when_the_product_ended_the_transaction() -> TestResult {
    for hook in [Hook::Erase, Hook::FurtherSubjects] {
        let (_container, pool, store) = database().await?;
        let directory = tempfile::tempdir()?;
        let capture = capture_in(directory.path())?;
        record(&capture, "alice-1", SUBJECT)?;
        let product = CassetteErasure::new(Ending::in_hook(hook), Some(capture));
        let mut work = baukit_erasure::ErasureStore::begin(&store).await?;
        assert!(product.erase(&mut work, SUBJECT).await.is_err());
        drop(work);
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);

        let outcome = service(store)?.erase(SUBJECT, None, KEY, &product).await?;
        assert_eq!(outcome.status, ErasureState::Completed);
        assert_eq!(stored(&pool).await?, erased());
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
    }
    Ok(())
}
