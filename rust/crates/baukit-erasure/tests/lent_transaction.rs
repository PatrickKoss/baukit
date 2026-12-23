//! A product or audit call ends the transaction it was lent and still returns `Ok`.
use crate::{
    cassette_erasure::{capture_in, record},
    postgres_database::database,
    profiles_product,
};

use std::{
    error::Error,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};

use baukit_audit::{
    AuditAction, AuditError, AuditEvents, NoAuditEvents, RecordingAuditEvents,
    TransactionalAuditEvents,
};
use baukit_erasure::{
    CassetteErasure, ErasureService, ErasureState, ErasureStore as _, IdentityRetention,
    NoAccountDeleter, PgUnitOfWork, PostgresErasureStore, ProductErasure,
};
use baukit_telemetry::testing::TraceCapture;
use baukit_test::FakeIdentityAccountDeleter;
use jiff::Timestamp;
use sqlx::{Connection as _, PgConnection, PgPool};

type TestResult = Result<(), Box<dyn Error>>;

const SUBJECT: &str = "alice";
const KEY: &str = "lent-transaction-key-01";

/// How a hook ends the transaction it was lent.
#[derive(Clone, Copy, Debug)]
enum End {
    /// Drops a nested `begin` before its answer, as a timeout does. sqlx then rolls back twice.
    DroppedBegin,
    Sql(&'static str),
}

impl End {
    async fn run(self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        match self {
            Self::DroppedBegin => {
                let mut context = Context::from_waker(Waker::noop());
                while let Poll::Ready(answered) = pin!(connection.begin()).poll(&mut context) {
                    assert!(answered.is_ok());
                }
                Ok(())
            }
            Self::Sql(sql) => sqlx::raw_sql(sql).execute(connection).await.map(drop),
        }
    }
}

const ROLLED_BACK: [End; 3] = [
    End::DroppedBegin,
    End::Sql("ROLLBACK"),
    End::Sql("ROLLBACK; BEGIN"),
];

/// Ends the transaction on one call only.
struct Once {
    end: End,
    calls_before: AtomicUsize,
}

impl Once {
    const fn on_call(call: usize, end: End) -> Self {
        Self {
            end,
            calls_before: AtomicUsize::new(call),
        }
    }

    async fn end(&self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        if self.calls_before.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.end.run(connection).await?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hook {
    Erase,
    FurtherSubjects,
}

struct Ending {
    hook: Hook,
    once: Once,
}

impl Ending {
    const fn on_call(call: usize, hook: Hook, end: End) -> Self {
        Self {
            hook,
            once: Once::on_call(call, end),
        }
    }
}

impl ProductErasure for Ending {
    async fn erase(&self, work: &mut PgUnitOfWork, subject: &str) -> Result<(), sqlx::Error> {
        profiles_product::Product.erase(work, subject).await?;
        if self.hook == Hook::Erase {
            self.once.end(work.connection()).await?;
        }
        Ok(())
    }

    async fn further_subjects(
        &self,
        work: &mut PgUnitOfWork,
        _: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        if self.hook == Hook::FurtherSubjects {
            self.once.end(work.connection()).await?;
        }
        Ok(Vec::new())
    }
}

struct EndingAudit {
    inner: RecordingAuditEvents,
    once: Once,
}

impl EndingAudit {
    fn ending(end: End) -> Self {
        Self {
            inner: RecordingAuditEvents::new(),
            once: Once::on_call(1, end),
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
        self.once.end(connection).await?;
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

/// The names of the hooks that a warning blames.
fn blamed(capture: &TraceCapture) -> Vec<String> {
    capture
        .log_lines()
        .iter()
        .filter_map(|line| Some(line.get("hook")?.as_str()?.to_owned()))
        .collect()
}

/// The first erasure must fail and record nothing, and the same request must work afterwards.
/// One warning names `hook`.
async fn check_erase<A: TransactionalAuditEvents + 'static>(
    pool: &PgPool,
    service: &ErasureService<NoAccountDeleter, A, PostgresErasureStore>,
    product: &impl ProductErasure,
    hook: &str,
) -> TestResult {
    let capture = TraceCapture::install();
    let first = service.erase(SUBJECT, None, KEY, product).await;
    assert_eq!(stored(pool).await?, untouched(), "answered {first:?}");
    assert!(first.is_err(), "{first:?}");
    assert_eq!(blamed(&capture), [hook]);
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

fn deleting(
    store: PostgresErasureStore,
    deleter: &Arc<FakeIdentityAccountDeleter>,
) -> Result<
    ErasureService<Arc<FakeIdentityAccountDeleter>, NoAuditEvents>,
    baukit_erasure::ErasureError,
> {
    ErasureService::new(
        store,
        IdentityRetention::Delete {
            deleter: Arc::clone(deleter),
            provider_id: "mock".to_owned(),
            inline_timeout: Duration::from_secs(2),
            max_attempts: 3,
        },
    )
}

async fn queued_jobs(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM job_outbox")
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_is_not_recorded_when_the_product_ended_its_transaction() -> TestResult {
    for end in ROLLED_BACK {
        for (call, hook) in [
            (1, Hook::Erase),
            (1, Hook::FurtherSubjects),
            (2, Hook::FurtherSubjects),
        ] {
            let (_container, pool, store) = database().await?;
            let name = match hook {
                Hook::Erase => "ProductErasure::erase",
                Hook::FurtherSubjects => "ProductErasure::further_subjects",
            };
            check_erase(
                &pool,
                &service(store)?,
                &Ending::on_call(call, hook, end),
                name,
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_that_the_product_committed_is_not_answered_as_completed() -> TestResult {
    for sql in ["COMMIT", "COMMIT; BEGIN", "COMMIT AND CHAIN"] {
        let (_container, pool, store) = database().await?;
        let service = service(store)?;
        let product = Ending::on_call(1, Hook::Erase, End::Sql(sql));
        let first = service.erase(SUBJECT, None, KEY, &product).await;
        assert!(first.is_err(), "{sql}: {first:?}");
        let (states, _, profiles) = stored(&pool).await?;
        assert!(
            !states.contains(&"completed".to_owned()),
            "{sql}: {states:?}"
        );
        assert_eq!(
            profiles, 0,
            "{sql}: the product's COMMIT stored the deletion"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_is_not_recorded_when_the_audit_sink_ended_its_transaction() -> TestResult {
    for end in ROLLED_BACK {
        let (_container, pool, store) = database().await?;
        let service = service(store)?.with_audit_events(EndingAudit::ending(end));
        check_erase(
            &pool,
            &service,
            &profiles_product::Product,
            "TransactionalAuditEvents::record_in",
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn no_account_is_deleted_when_the_audit_sink_ended_the_erasure() -> TestResult {
    for end in ROLLED_BACK {
        let (_container, pool, store) = database().await?;
        let deleter = Arc::new(FakeIdentityAccountDeleter::default());
        let service = deleting(store, &deleter)?.with_audit_events(EndingAudit::ending(end));
        let product = profiles_product::Product;
        let first = service.erase(SUBJECT, None, KEY, &product).await;
        assert_eq!(stored(&pool).await?, untouched(), "{end:?}: {first:?}");
        assert_eq!(queued_jobs(&pool).await?, 0, "{end:?}: {first:?}");
        assert!(first.is_err(), "{end:?}: {first:?}");
        assert!(deleter.calls().is_empty());

        let second = service.erase(SUBJECT, None, KEY, &product).await?;
        assert_eq!(second.status, ErasureState::Completed);
        assert_eq!(deleter.calls(), [SUBJECT]);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_operator_fence_fails_when_the_audit_sink_ended_its_transaction() -> TestResult {
    for end in ROLLED_BACK {
        let (_container, pool, store) = database().await?;
        let service = service(store)?.with_audit_events(EndingAudit::ending(end));
        let mut transaction = pool.begin().await?;
        let first = service
            .fence_as_operator_in_transaction(&mut transaction, SUBJECT)
            .await;
        drop(transaction);
        assert_eq!(stored(&pool).await?, untouched(), "{end:?}: {first:?}");
        assert!(first.is_err(), "{end:?}: {first:?}");

        let mut transaction = pool.begin().await?;
        service
            .fence_as_operator_in_transaction(&mut transaction, SUBJECT)
            .await?;
        transaction.commit().await?;
        assert_eq!(stored(&pool).await?, (vec!["completed".to_owned()], 1, 1));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_operator_queues_no_account_deletion_when_the_audit_sink_ended_the_transaction()
-> TestResult {
    for end in ROLLED_BACK {
        let (_container, pool, store) = database().await?;
        let deleter = Arc::new(FakeIdentityAccountDeleter::default());
        let service = deleting(store, &deleter)?.with_audit_events(EndingAudit::ending(end));
        let mut transaction = pool.begin().await?;
        let fenced = service
            .fence_as_operator_in_transaction(&mut transaction, SUBJECT)
            .await;
        drop(transaction);
        assert_eq!(queued_jobs(&pool).await?, 0, "{end:?}: {fenced:?}");
        assert!(fenced.is_err(), "{end:?}: {fenced:?}");
        assert_eq!(stored(&pool).await?, untouched());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn cassettes_stay_when_the_product_ended_the_transaction() -> TestResult {
    for end in ROLLED_BACK {
        for hook in [Hook::Erase, Hook::FurtherSubjects] {
            let (_container, pool, store) = database().await?;
            let directory = tempfile::tempdir()?;
            let capture = capture_in(directory.path())?;
            record(&capture, "alice-1", SUBJECT)?;
            let product = CassetteErasure::new(Ending::on_call(1, hook, end), Some(capture));
            let mut work = PgUnitOfWork::new(pool.begin().await?);
            assert!(product.erase(&mut work, SUBJECT).await.is_err());
            drop(work);
            assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
            assert_eq!(stored(&pool).await?, untouched(), "{hook:?} {end:?}");

            let outcome = service(store)?.erase(SUBJECT, None, KEY, &product).await?;
            assert_eq!(outcome.status, ErasureState::Completed);
            assert_eq!(stored(&pool).await?, erased());
            assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_transaction_the_caller_began_is_checked_from_the_first_call_on() -> TestResult {
    const HOOK: &str = "ProductErasure::erase";
    let (_container, pool, store) = database().await?;
    let product = profiles_product::Product;

    let mut intact = PgUnitOfWork::new(pool.begin().await?);
    store.require_open(&mut intact, HOOK).await?;
    product.erase(&mut intact, SUBJECT).await?;
    store.require_open(&mut intact, HOOK).await?;
    drop(intact);
    assert_eq!(stored(&pool).await?, untouched());

    let capture = TraceCapture::install();
    let mut ended = PgUnitOfWork::new(pool.begin().await?);
    End::DroppedBegin.run(ended.connection()).await?;
    assert!(store.require_open(&mut ended, HOOK).await.is_err());
    assert_eq!(blamed(&capture), [HOOK]);
    drop(ended);

    let mut replaced = PgUnitOfWork::new(pool.begin().await?);
    store.require_open(&mut replaced, HOOK).await?;
    End::Sql("ROLLBACK; BEGIN")
        .run(replaced.connection())
        .await?;
    assert!(store.require_open(&mut replaced, HOOK).await.is_err());
    assert_eq!(blamed(&capture), [HOOK, HOOK]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_ended_transaction_is_named_also_when_the_connection_is_gone() -> TestResult {
    const HOOK: &str = "ProductErasure::erase";
    let (_container, pool, store) = database().await?;
    let capture = TraceCapture::install();
    let mut work = PgUnitOfWork::new(pool.begin().await?);
    let backend: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(work.connection())
        .await?;
    End::DroppedBegin.run(work.connection()).await?;
    sqlx::query("SELECT pg_terminate_backend($1, 5000)")
        .bind(backend)
        .execute(&pool)
        .await?;
    let checked = store.require_open(&mut work, HOOK).await;
    assert!(
        matches!(
            &checked,
            Err(baukit_erasure::ErasureError::Database(sqlx::Error::Protocol(text)))
                if text == baukit_core::savepoint::TRANSACTION_ENDED
        ),
        "{checked:?}"
    );
    assert_eq!(blamed(&capture), [HOOK]);
    Ok(())
}
