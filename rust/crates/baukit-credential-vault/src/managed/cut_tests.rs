//! A pass and a start end when the network swallows their connection.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, Secret};
use baukit_test::{CuttableLink, PostgresTestContainer};
use sqlx::PgPool;
use tokio::time::timeout;

use super::{
    KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStep, PostgresKeyRingStore, ResealBatch, RingKeys, RingName, RootKey,
    RotationSchedule, SealedRows,
};

const LIMIT: Duration = Duration::from_millis(500);
/// Shorter than [`LIMIT`], so the next step gets the place within its own limit.
const FLUSH_LIMIT: Duration = Duration::from_millis(100);
const HANGS: Duration = Duration::from_secs(10);

type Rotation = KeyRotation<PostgresKeyRingStore, NoRows, Log>;

struct NoRows;

impl SealedRows<PostgresKeyRingStep> for NoRows {
    type Cursor = ();

    async fn count_by_version(
        &self,
        _: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        Ok(BTreeMap::new())
    }

    async fn reseal(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &RingKeys,
        _: Option<&()>,
        _: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        })
    }
}

/// Loses its connection in the first record.
struct Log {
    link: CuttableLink,
    cuts: AtomicBool,
}

impl KeyChangeLog<PostgresKeyRingStep> for Log {
    async fn record(
        &self,
        step: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        if self.cuts.swap(false, Ordering::SeqCst) {
            self.link.cut();
        }
        sqlx::query("SELECT 1").execute(step.connection()).await?;
        Ok(())
    }
}

/// The pool frees the place of a dropped query after [`FLUSH_LIMIT`], as the pool of `baukit-ops` does
/// after its `statement_timeout`.
async fn pool(link: &CuttableLink) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .after_release(|connection, _| {
            Box::pin(async move {
                let flushed = timeout(FLUSH_LIMIT, sqlx::Connection::flush(connection)).await;
                flushed.map_or(Err(sqlx::Error::PoolTimedOut), |flushed| {
                    flushed.map(|()| true)
                })
            })
        })
        .connect(link.url())
        .await
        .expect("connect")
}

async fn rotation(hook_cuts: bool) -> (PostgresTestContainer, CuttableLink, PgPool, Rotation) {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let server = baukit_test::start_postgres_with_migrations(migrations)
        .await
        .expect("start PostgreSQL");
    let link = CuttableLink::open(server.connection_url())
        .await
        .expect("open the link");
    let pool = pool(&link).await;
    let store = PostgresKeyRingStore::new(pool.clone()).with_answer_limit(LIMIT);
    let root = RootKey::new(LiveSecret::fixed(Secret::new(STANDARD.encode([7; 32]))));
    let keys = ManagedKeys::new(store, RingName::new("cut").expect("ring name"), root);
    let log = Log {
        link: link.clone(),
        cuts: AtomicBool::new(hook_cuts),
    };
    let rotation = KeyRotation::new(keys, NoRows, log, RotationSchedule::default())
        .expect("schedule")
        .with_hook_limit(LIMIT);
    (server, link, pool, rotation)
}

async fn start(rotation: &Rotation) -> Result<(), ManagedKeyError> {
    timeout(HANGS, rotation.start(PassTime::StoreClock))
        .await
        .expect("the start ends")
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_start_and_a_pass_end_after_a_cut() {
    let (_server, link, pool, rotation) = rotation(false).await;
    link.cut_idle(&pool).await;
    start(&rotation).await.expect_err("no answer");
    start(&rotation).await.expect("the next start works");

    link.cut_idle(&pool).await;
    let pass = async || {
        timeout(HANGS, rotation.pass(PassTime::StoreClock))
            .await
            .expect("the pass ends")
    };
    pass().await.expect_err("no answer");
    let report = pass().await.expect("the next pass works");

    assert!(report.changes.is_empty());
}

/// Stands for the 30 seconds after which PostgreSQL ends the step and unlocks the ring. That is
/// before the default limits of the client.
async fn end_idle_transactions(database: &PgPool) -> Vec<bool> {
    sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = current_database() AND state = 'idle in transaction'",
    )
    .fetch_all(database)
    .await
    .expect("end the sessions")
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_hook_ends_after_a_cut_and_its_change_is_made_once() {
    let (server, _link, _pool, rotation) = rotation(true).await;
    start(&rotation).await.expect_err("no answer in the hook");
    let database = PgPool::connect(server.connection_url())
        .await
        .expect("connect");
    assert_eq!(end_idle_transactions(&database).await, [true]);

    start(&rotation).await.expect("the next start works");

    let versions: Vec<i32> = sqlx::query_scalar("SELECT version FROM baukit_data_keys")
        .fetch_all(&database)
        .await
        .expect("versions");
    assert_eq!(versions, [1]);
}
