#![cfg(test)]
#[path = "support/postgres_database.rs"]
mod postgres_database;
#[path = "support/profiles_product.rs"]
mod profiles_product;

use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::managed::{
    KeyChangeKind, ManagedKeyError, MemoryKeyRingStore, PassTime, RootKey,
};
use baukit_erasure::{
    ERASURE_HASH_RING, ErasureError, ErasureHashKeys, ErasureOutcome, ErasurePreflight,
    ErasureService, ErasureState, ErasureStore as _, IdentityRetention, MemoryErasureStore,
    NoAccountDeleter, PostgresErasureStore, WriteFence, begin_fenced_write, reject_fenced_subject,
    test_support::{IgnoredKeyChanges, started_hash_keys, started_memory_store, test_root_key},
    with_write_fence,
};
use baukit_jobs::MemoryJobStore;
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use postgres_database::database;
use profiles_product::Product;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{error::Error, time::Duration};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const ERASE_KEY: &str = "rotation-erase-key-01";
const SECOND_KEY: &str = "rotation-erase-key-02";
const OTHER_ROOT_KEY: &str = "IiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiI=";
const LOCK_WAIT: Duration = Duration::from_millis(500);
const RETIRED_FOR: SignedDuration = SignedDuration::from_hours(48);

fn earlier_login() -> Option<Timestamp> {
    Some(Timestamp::now() - SignedDuration::from_mins(5))
}

fn later_login() -> Option<Timestamp> {
    Some(Timestamp::now() + SignedDuration::from_mins(5))
}

fn service(
    store: &PostgresErasureStore,
) -> Result<ErasureService<NoAccountDeleter>, baukit_erasure::ErasureError> {
    ErasureService::new(store.clone(), IdentityRetention::Retain)
}

/// Another instance, whose cache holds the keys of now.
async fn instance(pool: &PgPool) -> Result<PostgresErasureStore, ManagedKeyError> {
    let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
    keys.managed().refresh().await?;
    Ok(PostgresErasureStore::new(pool.clone(), keys))
}

/// Makes the next version active. No other instance hears of it.
async fn rotate(store: &PostgresErasureStore) -> Result<Vec<KeyChangeKind>, ManagedKeyError> {
    store.hash_keys().managed().request_rotation().await?;
    let mut changes = Vec::new();
    for wait in [SignedDuration::ZERO, SignedDuration::from_mins(10)] {
        changes.extend(pass(store, wait).await?);
    }
    store.hash_keys().managed().refresh().await?;
    Ok(changes)
}

async fn pass(
    store: &PostgresErasureStore,
    wait: SignedDuration,
) -> Result<Vec<KeyChangeKind>, ManagedKeyError> {
    let rotation = store.hash_keys().rotation(IgnoredKeyChanges)?;
    let report = rotation.pass(PassTime::At(Timestamp::now() + wait)).await?;
    Ok(report.changes.iter().map(|change| change.kind).collect())
}

async fn versions(pool: &PgPool, table: &str) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(match table {
        "fences" => "SELECT key_version FROM erasure_fences ORDER BY key_version",
        "operations" => "SELECT key_version FROM erasure_operations ORDER BY key_version",
        _ => "SELECT version FROM baukit_data_keys WHERE ring = 'erasure_hashes' ORDER BY version",
    })
    .fetch_all(pool)
    .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_reader_finds_a_fence_under_a_key_its_instance_never_saw() -> TestResult {
    let (_container, pool, _) = database().await?;
    let stale = instance(&pool).await?;
    let rotated = instance(&pool).await?;
    rotate(&rotated).await?;
    let login = earlier_login();
    let erased = service(&rotated)?
        .erase("alice", login, ERASE_KEY, &Product)
        .await?;
    assert_eq!(versions(&pool, "fences").await?, [2]);

    assert!(stale.is_fenced("alice", login).await?);
    assert!(!stale.is_fenced("bob", login).await?);
    assert!(matches!(
        reject_fenced_subject(&stale, "alice", login).await,
        Err(ErasureError::ProfileErased)
    ));
    let mut transaction = pool.begin().await?;
    let guarded = stale.guard_subject(&mut transaction, "alice", login).await;
    assert!(matches!(guarded, Err(ErasureError::ProfileErased)));
    transaction.rollback().await?;
    assert!(matches!(
        stale.begin_guarded_write("alice", login).await,
        Err(ErasureError::ProfileErased)
    ));
    let fence = WriteFence::new(stale.clone(), "alice", login);
    assert!(matches!(
        with_write_fence(fence, begin_fenced_write(&pool)).await,
        Err(ErasureError::ProfileErased)
    ));
    assert_eq!(
        stale.status("alice", erased.operation_id).await?.as_ref(),
        Some(&erased)
    );
    assert_eq!(
        service(&stale)?
            .preflight("alice", login, ERASE_KEY)
            .await?,
        ErasurePreflight::Replay(erased.clone())
    );
    let replayed = service(&stale)?
        .erase("alice", login, ERASE_KEY, &Product)
        .await?;
    assert_eq!(replayed, erased);
    assert!(matches!(
        service(&stale)?
            .erase("bob", login, ERASE_KEY, &Product)
            .await,
        Err(ErasureError::Conflict)
    ));
    assert_eq!(versions(&pool, "operations").await?, [2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn instances_that_know_different_keys_wait_for_each_other() -> TestResult {
    let (_container, pool, store) = database().await?;
    let mut before = store.begin().await?;
    store.lock_key(&mut before, ERASE_KEY).await?;
    let guarded = store.begin_guarded_write("alice", None).await?;
    let rotated = instance(&pool).await?;
    rotate(&rotated).await?;

    let mut after = rotated.begin().await?;
    let same_key = rotated.lock_key(&mut after, ERASE_KEY);
    assert!(tokio::time::timeout(LOCK_WAIT, same_key).await.is_err());
    let same_subject = rotated.begin_guarded_write("alice", None);
    assert!(tokio::time::timeout(LOCK_WAIT, same_subject).await.is_err());
    tokio::time::timeout(LOCK_WAIT, rotated.begin_guarded_write("bob", None)).await??;

    drop((before, after));
    guarded.rollback().await?;
    tokio::time::timeout(LOCK_WAIT * 4, rotated.begin_guarded_write("alice", None)).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn one_idempotency_key_stays_one_operation_across_a_rotation() -> TestResult {
    let (_container, pool, store) = database().await?;
    let login = earlier_login();
    let erased = service(&store)?
        .erase("alice", login, ERASE_KEY, &Product)
        .await?;
    rotate(&store).await?;
    let replayed = service(&store)?
        .erase("alice", later_login(), ERASE_KEY, &Product)
        .await?;
    assert_eq!(replayed, erased);
    assert!(matches!(
        service(&store)?
            .erase("bob", login, ERASE_KEY, &Product)
            .await,
        Err(ErasureError::Conflict)
    ));
    assert_eq!(versions(&pool, "operations").await?, [1]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_subject_that_erases_again_keeps_one_fence_under_the_active_key() -> TestResult {
    let (_container, pool, store) = database().await?;
    let first_login = earlier_login();
    service(&store)?
        .erase("alice", first_login, ERASE_KEY, &Product)
        .await?;
    rotate(&store).await?;
    assert!(store.is_fenced("alice", first_login).await?);
    let second_login = later_login();
    store.begin_guarded_write("alice", second_login).await?;
    service(&store)?
        .erase("alice", second_login, SECOND_KEY, &Product)
        .await?;
    assert_eq!(versions(&pool, "fences").await?, [2]);
    assert_eq!(versions(&pool, "operations").await?, [1, 2]);
    assert!(store.is_fenced("alice", first_login).await?);
    assert!(store.is_fenced("alice", None).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_newest_of_two_fences_of_one_subject_decides() -> TestResult {
    let (_container, pool, store) = database().await?;
    rotate(&store).await?;
    let first = Timestamp::now() - SignedDuration::from_hours(2);
    let second = Timestamp::now() - SignedDuration::from_hours(1);
    let hashes = store.subject_hashes("alice").await?;
    for (hash, version, erased_at) in [(0, 1, first), (1, 2, second)] {
        sqlx::query("INSERT INTO erasure_fences (subject_hash, ring, key_version, erased_at) VALUES ($1, $2, $3, $4)")
            .bind(&hashes[hash])
            .bind(ERASURE_HASH_RING)
            .bind(version)
            .bind(erased_at.to_sqlx())
            .execute(&pool)
            .await?;
    }
    let between = Some(first + SignedDuration::from_mins(1));
    assert!(store.is_fenced("alice", between).await?);
    assert!(store.begin_guarded_write("alice", between).await.is_err());
    let after = Some(second + SignedDuration::from_mins(1));
    assert!(!store.is_fenced("alice", after).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_path_runs_on_one_connection_and_an_empty_cache() -> TestResult {
    let (container, _, _) = database().await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(1))
        .connect(container.connection_url())
        .await?;
    let cold = || {
        let keys = ErasureHashKeys::new(pool.clone(), test_root_key())?;
        Ok::<_, ManagedKeyError>(PostgresErasureStore::new(pool.clone(), keys))
    };
    let login = earlier_login();
    cold()?
        .begin_guarded_write("alice", login)
        .await?
        .commit()
        .await?;
    let mut transaction = pool.begin().await?;
    service(&cold()?)?
        .fence_as_operator_in_transaction(&mut transaction, "bob")
        .await?;
    transaction.commit().await?;
    service(&cold()?)?
        .preflight("alice", login, ERASE_KEY)
        .await?;
    let erased = service(&cold()?)?
        .erase("alice", login, ERASE_KEY, &Product)
        .await?;
    assert!(
        cold()?
            .status("alice", erased.operation_id)
            .await?
            .is_some()
    );
    assert!(cold()?.is_fenced("alice", login).await?);
    assert!(cold()?.is_fenced("bob", login).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_key_goes_only_after_the_last_fence_and_operation_that_name_it() -> TestResult {
    const DELETE_KEY: &str =
        "DELETE FROM baukit_data_keys WHERE ring = 'erasure_hashes' AND version = 1";
    let (_container, pool, store) = database().await?;
    service(&store)?
        .erase("alice", None, ERASE_KEY, &Product)
        .await?;
    rotate(&store).await?;
    assert_eq!(pass(&store, RETIRED_FOR).await?, []);
    assert!(sqlx::query(DELETE_KEY).execute(&pool).await.is_err());

    sqlx::query("DELETE FROM erasure_operations")
        .execute(&pool)
        .await?;
    assert!(sqlx::query(DELETE_KEY).execute(&pool).await.is_err());
    assert_eq!(pass(&store, RETIRED_FOR).await?, []);
    assert!(store.is_fenced("alice", None).await?);

    sqlx::query("DELETE FROM erasure_fences")
        .execute(&pool)
        .await?;
    assert_eq!(pass(&store, RETIRED_FOR).await?, [KeyChangeKind::Deleted]);
    assert_eq!(versions(&pool, "keys").await?, [2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_migration_refuses_rows_of_the_configured_secret() -> TestResult {
    const LEGACY: [(&str, &str); 2] = [
        (
            "erasure_fences",
            "INSERT INTO erasure_fences (subject_hash) VALUES (decode(repeat('ab', 32), 'hex'))",
        ),
        (
            "erasure_operations",
            "INSERT INTO erasure_operations (id, subject_hash, key_hash, state, response) \
             VALUES (gen_random_uuid(), decode(repeat('ab', 32), 'hex'), \
                     decode(repeat('cd', 32), 'hex'), 'pending', '{}')",
        ),
    ];
    let (_container, pool, _) = database().await?;
    sqlx::raw_sql(
        "ALTER TABLE erasure_fences DROP COLUMN ring, DROP COLUMN key_version; \
         ALTER TABLE erasure_operations DROP COLUMN ring, DROP COLUMN key_version",
    )
    .execute(&pool)
    .await?;
    for (table, insert) in LEGACY {
        sqlx::raw_sql(insert).execute(&pool).await?;
        let refused = sqlx::raw_sql(baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL)
            .execute(&pool)
            .await;
        let message = refused.err().map(|error| error.to_string());
        assert!(
            message
                .as_ref()
                .is_some_and(|text| text.contains("hashed with the configured secret")),
            "{table}: {message:?}"
        );
        sqlx::raw_sql("TRUNCATE erasure_fences, erasure_operations")
            .execute(&pool)
            .await?;
    }
    for _ in 0..2 {
        sqlx::raw_sql(baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL)
            .execute(&pool)
            .await?;
    }
    let store = PostgresErasureStore::new(pool.clone(), started_hash_keys(&pool).await?);
    service(&store)?
        .erase("alice", None, ERASE_KEY, &Product)
        .await?;
    sqlx::raw_sql(baukit_erasure::POSTGRES_HASH_KEYS_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    assert!(store.is_fenced("alice", None).await?);
    Ok(())
}

async fn fence(store: &MemoryErasureStore, subject: &str, key: &str) -> TestResult {
    let outcome = ErasureOutcome {
        status: ErasureState::Pending,
        operation_id: Uuid::new_v4(),
        completed_at: None,
    };
    let mut work = store.begin().await?;
    store
        .record_operation(&mut work, subject, key, &outcome)
        .await?;
    Ok(store.commit(work).await?)
}

#[tokio::test]
async fn a_locked_erase_key_holds_back_only_itself_in_memory() -> TestResult {
    let store = started_memory_store(MemoryJobStore::new()).await?;
    let mut holder = store.begin().await?;
    store.lock_key(&mut holder, ERASE_KEY).await?;
    let mut other = store.begin().await?;
    tokio::time::timeout(LOCK_WAIT, store.lock_key(&mut other, SECOND_KEY)).await??;
    let mut waiting = store.begin().await?;
    let same_key = store.lock_key(&mut waiting, ERASE_KEY);
    assert!(tokio::time::timeout(LOCK_WAIT, same_key).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_ring_that_does_not_open_is_an_error_and_never_an_open_fence() -> TestResult {
    let ring = MemoryKeyRingStore::new();
    let keys = ErasureHashKeys::in_memory(ring.clone(), test_root_key())?;
    let store = MemoryErasureStore::new(MemoryJobStore::new(), keys);
    assert!(matches!(
        store.is_fenced("alice", None).await,
        Err(ErasureError::HashKeys(ManagedKeyError::NoActiveKey(_)))
    ));
    store
        .hash_key_rotation()?
        .start(PassTime::StoreClock)
        .await?;
    fence(&store, "alice", ERASE_KEY).await?;
    let wrong_root = RootKey::new(LiveSecret::fixed(Secret::new(OTHER_ROOT_KEY.into())));
    let blind = MemoryErasureStore::new(
        MemoryJobStore::new(),
        ErasureHashKeys::in_memory(ring, wrong_root)?,
    );
    let mut work = blind.begin().await?;
    for result in [
        blind.is_fenced("alice", None).await.map(drop),
        blind.guard(&mut work, "alice", None).await,
        blind
            .peek_receipt_for_key("alice", ERASE_KEY)
            .await
            .map(drop),
    ] {
        assert!(
            matches!(
                result,
                Err(ErasureError::HashKeys(
                    ManagedKeyError::UnopenableKey { .. }
                ))
            ),
            "{result:?}"
        );
    }
    Ok(())
}

/// A fence lives for years, so its old key must not look like a stuck or overdue rotation.
#[tokio::test(flavor = "current_thread")]
async fn an_old_key_that_a_fence_keeps_reports_no_delay() -> TestResult {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _recording = metrics::set_default_local_recorder(&recorder);
    let store = started_memory_store(MemoryJobStore::new()).await?;
    let rotation = store.hash_key_rotation()?;
    fence(&store, "alice", ERASE_KEY).await?;
    store.hash_keys().managed().request_rotation().await?;
    let mut at = Timestamp::now();
    for _ in 0..4 {
        rotation.pass(PassTime::At(at)).await?;
        at += SignedDuration::from_hours(24 * 365);
    }
    let gauges: Vec<(String, f64)> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, value)| match value {
            DebugValue::Gauge(value) => Some((key.key().name().to_owned(), value.into_inner())),
            _ => None,
        })
        .collect();
    let of = |name: &str| -> Vec<f64> {
        gauges
            .iter()
            .filter(|(gauge, _)| gauge == name)
            .map(|(_, value)| *value)
            .collect()
    };
    assert_eq!(of("data_key_rotation_overdue_seconds"), [0.0]);
    assert!(of("data_key_age_seconds").is_empty());
    assert_eq!(of("data_key_rows").iter().sum::<f64>(), 2.0);
    assert!(store.is_fenced("alice", None).await?);
    Ok(())
}

#[tokio::test]
async fn the_last_subject_hash_can_belong_to_a_key_that_is_not_active_yet() -> TestResult {
    let store = started_memory_store(MemoryJobStore::new()).await?;
    let active = store.subject_hashes("alice")?;
    assert_eq!(active.len(), 1);

    store.hash_keys().managed().request_rotation().await?;
    let pass = store
        .hash_key_rotation()?
        .pass(PassTime::At(Timestamp::now()))
        .await?;
    let changes: Vec<_> = pass.changes.iter().map(|change| change.kind).collect();
    assert_eq!(changes, [KeyChangeKind::Prepared]);

    let hashes = store.subject_hashes("alice")?;
    assert_eq!(hashes.len(), 2);
    assert!(hashes.starts_with(&active));
    Ok(())
}
