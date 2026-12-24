#![cfg(test)]
//! The credentials ring on PostgreSQL: requests during a rotation, stale writers and ownership.

use std::{
    collections::BTreeMap,
    future::poll_fn,
    path::PathBuf,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::Duration,
};

use baukit_credential_vault::{
    CredentialSecrets, CredentialVault as _, CredentialVaultError,
    managed::{
        CREDENTIALS_MIGRATION_SQL, KeyChange, KeyChangeLog, KeyRingStore as _, KeyRotation,
        KeyState, ManagedKeyError, ManagedKeys, PassTime, PostgresCredentialVault,
        PostgresKeyRingStep, PostgresKeyRingStore, ResealBatch, RingKeys, RotationSchedule,
        SealedRows, erase_owner_credentials,
    },
};
use baukit_test::PostgresTestContainer;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support;
use support::{DAY, at, ring, root};

type TestError = Box<dyn std::error::Error + Send + Sync>;

const FIVE_MINUTES: i64 = 5 * 60;
const WRITERS: u128 = 4;
const MAX_PASSES: usize = 50;
const LOCK_POLL: Duration = Duration::from_millis(20);

pub(crate) struct NoLog;

impl KeyChangeLog<PostgresKeyRingStep> for NoLog {
    async fn record(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &KeyChange,
    ) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

/// Counts the rows and never seals one again.
struct WithoutReseal(PostgresCredentialVault);

impl SealedRows<PostgresKeyRingStep> for WithoutReseal {
    type Cursor = Uuid;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        self.0.count_by_version(step).await
    }

    async fn reseal(
        &self,
        _: &mut PostgresKeyRingStep,
        _: &RingKeys,
        _: Option<&Uuid>,
        limit: u32,
    ) -> Result<ResealBatch<Uuid>, ManagedKeyError> {
        Ok(ResealBatch::after_rows(&[], limit, |id: &Uuid| *id))
    }
}

type Rotation<R> = KeyRotation<PostgresKeyRingStore, R, NoLog>;

struct Instance {
    keys: ManagedKeys<PostgresKeyRingStore>,
    vault: PostgresCredentialVault,
}

impl Instance {
    fn new(pool: &PgPool) -> Self {
        let keys = ManagedKeys::new(PostgresKeyRingStore::new(pool.clone()), ring(), root(1));
        let vault = PostgresCredentialVault::new(pool.clone(), keys.clone());
        Self { keys, vault }
    }

    fn rotation<R: SealedRows<PostgresKeyRingStep>>(&self, rows: R) -> Rotation<R> {
        KeyRotation::new(self.keys.clone(), rows, NoLog, RotationSchedule::default())
            .expect("the default schedule")
    }
}

async fn database() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, pool))
}

fn token(value: &str) -> Result<CredentialSecrets, CredentialVaultError> {
    CredentialSecrets::new()
        .with("access_token", value.as_bytes())?
        .with("refresh_token", value.as_bytes())
}

async fn versions(pool: &PgPool) -> Result<Vec<i32>, TestError> {
    let sql = "SELECT DISTINCT key_version FROM baukit_credentials ORDER BY 1";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

async fn states(pool: &PgPool) -> Result<Vec<(i32, KeyState)>, TestError> {
    let keys = PostgresKeyRingStore::new(pool.clone())
        .load(&ring())
        .await?;
    Ok(keys.iter().map(|key| (key.version, key.state)).collect())
}

/// Takes every step of one rotation, with the wait of each state as already over.
async fn rotate<R: SealedRows<PostgresKeyRingStep>>(
    instance: &Instance,
    rotation: &Rotation<R>,
) -> Result<(), TestError> {
    instance.keys.request_rotation().await?;
    for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
        rotation.pass(PassTime::At(at(seconds))).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn requests_during_a_rotation_lose_no_credential() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;

    let stop = Arc::new(AtomicBool::new(false));
    let mut writers = tokio::task::JoinSet::new();
    for writer in 1..=WRITERS {
        let (vault, stop) = (one.vault.clone(), Arc::clone(&stop));
        writers.spawn(async move {
            let (owner, scope) = (Uuid::from_u128(writer), Uuid::from_u128(writer));
            let mut round = 0_u32;
            while round == 0 || !stop.load(Ordering::Relaxed) {
                round += 1;
                let value = format!("{writer}/{round}");
                vault.store(owner, scope, &token(&value)?).await?;
                let loaded = vault.load(owner, scope).await?;
                assert!(
                    loaded == token(&value)?,
                    "writer {writer} lost round {round}"
                );
            }
            Ok::<_, CredentialVaultError>((owner, scope, format!("{writer}/{round}")))
        });
    }
    rotate(&one, &rotation).await?;
    one.keys.refresh().await?;
    for _ in 0..MAX_PASSES {
        if states(&pool).await? == [(2, KeyState::Active)] {
            break;
        }
        let late = PassTime::At(at(FIVE_MINUTES + DAY));
        rotation.pass(late).await?;
    }
    stop.store(true, Ordering::Relaxed);

    let last: Vec<_> = writers.join_all().await;
    assert_eq!(states(&pool).await?, [(2, KeyState::Active)]);
    assert_eq!(versions(&pool).await?, [2]);
    let other = Instance::new(&pool);
    for written in last {
        let (owner, scope, value) = written?;
        assert!(other.vault.load(owner, scope).await? == token(&value)?);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_instance_that_never_refreshes_reads_and_writes_after_a_rotation()
-> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let (one, stale) = (Instance::new(&pool), Instance::new(&pool));
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let (owner, scope, late) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    one.vault.store(owner, scope, &token("before")?).await?;
    assert_eq!(stale.keys.active_keys().await?.active_version(), 1);
    rotate(&one, &rotation).await?;
    assert_eq!(states(&pool).await?, [(2, KeyState::Active)]);

    stale.vault.store(owner, late, &token("after")?).await?;
    assert!(stale.vault.load(owner, scope).await? == token("before")?);
    assert!(one.vault.load(owner, late).await? == token("after")?);
    assert_eq!(versions(&pool).await?, [2]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_key_stays_while_its_rows_are_not_sealed_again() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(WithoutReseal(one.vault.clone()));
    rotation.start(PassTime::At(at(0))).await?;
    let (owner, scope) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let secrets = token("kept")?;
    one.vault.store(owner, scope, &secrets).await?;
    rotate(&one, &rotation).await?;
    assert_eq!(
        states(&pool).await?,
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    assert!(one.vault.load(owner, scope).await? == secrets);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_credential_copied_over_another_scope_never_opens() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let (attacker, victim) = (Uuid::from_u128(1), Uuid::from_u128(2));
    one.vault
        .store(attacker, attacker, &token("theirs")?)
        .await?;
    one.vault.store(victim, victim, &token("mine")?).await?;

    sqlx::query(
        "UPDATE baukit_credentials SET (record_id, key_version, field_names, ciphertexts, nonces) =
             (SELECT record_id, key_version, field_names, ciphertexts, nonces
              FROM baukit_credentials WHERE scope_id = $2)
         WHERE scope_id = $1",
    )
    .bind(attacker)
    .bind(victim)
    .execute(&pool)
    .await?;
    let copied = one.vault.load(attacker, attacker).await;
    assert!(matches!(
        copied,
        Err(CredentialVaultError::DecryptionFailed)
    ));

    rotate(&one, &rotation).await?;
    assert!(one.vault.load(attacker, attacker).await.is_err());
    assert!(one.vault.load(victim, victim).await? == token("mine")?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_the_owner_replaces_or_deletes_a_credential() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    sqlx::raw_sql(CREDENTIALS_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    let one = Instance::new(&pool);
    one.rotation(one.vault.clone())
        .start(PassTime::StoreClock)
        .await?;
    let (owner, stranger, scope) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    one.vault.store(owner, scope, &token("mine")?).await?;

    let replaced = one.vault.store(stranger, scope, &token("theirs")?).await;
    assert!(matches!(replaced, Err(CredentialVaultError::NotFound)));
    let deleted = one.vault.delete(stranger, scope).await;
    assert!(matches!(deleted, Err(CredentialVaultError::NotFound)));
    assert!(one.vault.load(owner, scope).await? == token("mine")?);

    one.vault.delete(owner, scope).await?;
    let gone = one.vault.load(owner, scope).await;
    assert!(matches!(gone, Err(CredentialVaultError::NotFound)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn another_owner_gets_the_answer_of_a_missing_credential() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    one.rotation(one.vault.clone())
        .start(PassTime::StoreClock)
        .await?;
    let (owner, stranger) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (scope, missing) = (Uuid::from_u128(3), Uuid::from_u128(4));
    one.vault.store(owner, scope, &token("mine")?).await?;

    for who in [owner, stranger] {
        let absent = one.vault.load(who, missing).await;
        assert!(matches!(absent, Err(CredentialVaultError::NotFound)));
    }
    let denied = one.vault.load(stranger, scope).await;
    assert!(matches!(denied, Err(CredentialVaultError::NotFound)));
    assert!(one.vault.load(owner, scope).await? == token("mine")?);

    sqlx::query("UPDATE baukit_credentials SET record_id = $1")
        .bind(missing)
        .execute(&pool)
        .await?;
    let broken = one.vault.load(owner, scope).await;
    assert!(matches!(
        broken,
        Err(CredentialVaultError::DecryptionFailed)
    ));
    let denied = one.vault.load(stranger, scope).await;
    assert!(matches!(denied, Err(CredentialVaultError::NotFound)));
    Ok(())
}

async fn change_owner(pool: &PgPool, scope: Uuid, owner: Uuid) -> Result<(), TestError> {
    sqlx::query("UPDATE baukit_credentials SET owner_id = $1 WHERE scope_id = $2")
        .bind(owner)
        .bind(scope)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_credential_whose_owner_changed_in_the_table_never_opens() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    one.rotation(one.vault.clone())
        .start(PassTime::StoreClock)
        .await?;
    let (owner, attacker, scope) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
    one.vault.store(owner, scope, &token("mine")?).await?;

    change_owner(&pool, scope, attacker).await?;
    let stolen = one.vault.load(attacker, scope).await;
    assert!(matches!(
        stolen,
        Err(CredentialVaultError::DecryptionFailed)
    ));

    change_owner(&pool, scope, owner).await?;
    assert!(one.vault.load(owner, scope).await? == token("mine")?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotation_seals_honest_rows_and_never_repairs_a_changed_owner() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let (owner, attacker) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (honest, changed) = (Uuid::from_u128(3), Uuid::from_u128(4));
    one.vault.store(owner, honest, &token("kept")?).await?;
    one.vault.store(owner, changed, &token("mine")?).await?;
    change_owner(&pool, changed, attacker).await?;

    one.keys.request_rotation().await?;
    rotation.pass(PassTime::At(at(0))).await?;
    let report = rotation.pass(PassTime::At(at(FIVE_MINUTES))).await?;
    assert_eq!((report.resealed, report.unopenable_rows), (1, 1));
    let sql = "SELECT key_version FROM baukit_credentials ORDER BY scope_id";
    let sealed_with: Vec<i32> = sqlx::query_scalar(sql).fetch_all(&pool).await?;
    assert_eq!(sealed_with, [2, 1]);

    assert!(one.vault.load(owner, honest).await? == token("kept")?);
    let stolen = one.vault.load(attacker, changed).await;
    assert!(matches!(
        stolen,
        Err(CredentialVaultError::DecryptionFailed)
    ));
    rotation.pass(PassTime::At(at(FIVE_MINUTES + DAY))).await?;
    assert_eq!(
        states(&pool).await?,
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rotation_never_overwrites_a_credential_that_changes_while_it_runs()
-> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let (owner, scope) = (Uuid::from_u128(1), Uuid::from_u128(2));
    one.vault.store(owner, scope, &token("newer")?).await?;
    sqlx::query("CREATE TABLE newer AS SELECT * FROM baukit_credentials")
        .execute(&pool)
        .await?;
    one.vault.store(owner, scope, &token("older")?).await?;
    one.keys.request_rotation().await?;
    rotation.pass(PassTime::At(at(0))).await?;

    let mut writer = pool.begin().await?;
    sqlx::query(
        "UPDATE baukit_credentials AS stored
         SET record_id = newer.record_id, ciphertexts = newer.ciphertexts, nonces = newer.nonces
         FROM newer WHERE stored.scope_id = newer.scope_id",
    )
    .execute(&mut *writer)
    .await?;
    let late = one.rotation(one.vault.clone());
    let pass = tokio::spawn(async move { late.pass(PassTime::At(at(FIVE_MINUTES))).await });
    while !pass.is_finished() && !someone_waits_for_a_lock(&pool).await? {
        tokio::time::sleep(LOCK_POLL).await;
    }
    writer.commit().await?;
    assert_eq!(pass.await??.resealed, 0);
    assert!(one.vault.load(owner, scope).await? == token("newer")?);

    let next = rotation.pass(PassTime::At(at(FIVE_MINUTES))).await?;
    assert_eq!(next.resealed, 1);
    assert_eq!(versions(&pool).await?, [2]);
    assert!(one.vault.load(owner, scope).await? == token("newer")?);
    Ok(())
}

async fn someone_waits_for_a_lock(pool: &PgPool) -> Result<bool, TestError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')";
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_in_a_transaction_survives_a_deleted_key() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let current = Instance::new(&pool);
    let rotation = current.rotation(current.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let stale = Instance::new(&pool);
    assert_eq!(stale.keys.active_keys().await?.active_version(), 1);
    rotate(&current, &rotation).await?;

    let (owner, scope) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let mut transaction = pool.begin().await?;
    stale
        .vault
        .store_in(&mut transaction, owner, scope, &token("kept")?)
        .await?;
    transaction.commit().await?;
    assert_eq!(versions(&pool).await?, [2]);
    current.vault.load(owner, scope).await?;

    let mut transaction = pool.begin().await?;
    current
        .vault
        .store_in(
            &mut transaction,
            owner,
            Uuid::from_u128(3),
            &token("dropped")?,
        )
        .await?;
    transaction.rollback().await?;
    assert!(matches!(
        current.vault.load(owner, Uuid::from_u128(3)).await,
        Err(CredentialVaultError::NotFound)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_deletes_the_credentials_of_one_owner() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    let rotation = one.rotation(one.vault.clone());
    rotation.start(PassTime::At(at(0))).await?;
    let (erased, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
    for (owner, scope) in [(erased, 11), (erased, 12), (other, 13)] {
        one.vault
            .store(owner, Uuid::from_u128(scope), &token("secret")?)
            .await?;
    }
    let mut transaction = pool.begin().await?;
    assert_eq!(erase_owner_credentials(&mut transaction, erased).await?, 2);
    transaction.commit().await?;
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT owner_id FROM baukit_credentials")
        .fetch_all(&pool)
        .await?;
    assert_eq!(left, [other]);
    Ok(())
}

/// PostgreSQL can answer before a poll reads the socket, so a single write that ended does not
/// show that there is no later point to drop it at.
const ENDED_IN_A_ROW: usize = 50;

/// Polls `write` at most `polls` times and then drops it. `true` when it ended before that.
async fn ends_within<F: Future>(polls: usize, write: F) -> bool {
    let mut write = pin!(write);
    let mut done = 0;
    poll_fn(|context| {
        done += 1;
        match write.as_mut().poll(context) {
            Poll::Ready(_) => Poll::Ready(true),
            Poll::Pending if done >= polls => Poll::Ready(false),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_failed_or_dropped_store_leaves_the_transaction_to_its_caller() -> Result<(), TestError> {
    let (_fixture, pool) = database().await?;
    let one = Instance::new(&pool);
    one.rotation(one.vault.clone())
        .start(PassTime::At(at(0)))
        .await?;
    sqlx::query("CREATE TABLE caller_writes (made_by text NOT NULL)")
        .execute(&pool)
        .await?;
    let caller_write = "INSERT INTO caller_writes VALUES ('caller')";
    let (owner, scope, secret) = (Uuid::from_u128(1), Uuid::from_u128(2), token("lost")?);

    let mut aborted = pool.begin().await?;
    let broken = sqlx::query("SELECT 1 / 0").execute(&mut *aborted).await;
    assert!(broken.is_err());
    let stored = one.vault.store_in(&mut aborted, owner, scope, &secret);
    assert!(stored.await.is_err());
    let late = sqlx::query(caller_write).execute(&mut *aborted).await;
    assert!(late.is_err());
    aborted.rollback().await?;

    let (mut polls, mut ended) = (1, 0);
    while ended < ENDED_IN_A_ROW {
        let mut transaction = pool.begin().await?;
        let store = one.vault.store_in(&mut transaction, owner, scope, &secret);
        let write_ended = ends_within(polls, store).await;
        sqlx::query(caller_write).execute(&mut *transaction).await?;
        transaction.rollback().await?;
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM caller_writes) + (SELECT count(*) FROM baukit_credentials)",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(left, 0, "a store dropped after {polls} polls");
        if write_ended {
            ended += 1;
        } else {
            ended = 0;
            polls += 1;
        }
    }
    assert!(polls > 3, "the store ended after {polls} polls");
    Ok(())
}
