#![cfg(test)]
//! A push send may still run while its owner's account is erased. Whatever finishes last, no claim
//! and no pending ticket of the owner may stay behind, because a ticket holds a device token.

use std::{
    error::Error,
    future::poll_fn,
    io,
    path::PathBuf,
    pin::pin,
    str::FromStr as _,
    sync::{Arc, Mutex},
    task::Poll,
    time::Duration,
};

use baukit_push::{
    DeliveryClaim, DeliveryClaimStore, DeliveryKind, DevicePlatform, DeviceRegistration,
    DeviceRegistry, DeviceToken, PendingReceipt, PendingReceiptStore, PostgresDeliveryClaimStore,
    PostgresDeviceRegistry, PostgresPendingReceiptStore, PushTicketId, erase_owner_delivery_claims,
    erase_owner_pending_receipts, erase_owner_push_devices,
};
use baukit_test::PostgresTestContainer;
use jiff::{Timestamp, civil::Date};
use sqlx::{ConnectOptions as _, PgConnection, PgPool, postgres::PgConnectOptions};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
const LOCK_POLL: Duration = Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;

struct Stores {
    container: PostgresTestContainer,
    pool: PgPool,
    registry: PostgresDeviceRegistry,
    claims: PostgresDeliveryClaimStore,
    receipts: PostgresPendingReceiptStore,
}

impl Stores {
    async fn start() -> Result<Self, TestError> {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        Ok(Self {
            registry: PostgresDeviceRegistry::new(pool.clone()),
            claims: PostgresDeliveryClaimStore::new(pool.clone()).with_device_check(),
            receipts: PostgresPendingReceiptStore::new(pool.clone()),
            container,
            pool,
        })
    }

    async fn owner_with_device(&self) -> Result<Uuid, TestError> {
        let owner_id = Uuid::now_v7();
        self.registry
            .register(DeviceRegistration::new(
                owner_id,
                device(owner_id)?,
                DevicePlatform::Ios,
                NOW,
            ))
            .await?;
        Ok(owner_id)
    }

    async fn rows_of(&self, owner_id: Uuid) -> Result<(i64, i64), TestError> {
        Ok(sqlx::query_as(
            "SELECT (SELECT count(*) FROM push_delivery_claims WHERE owner_id = $1),
                    (SELECT count(*) FROM push_pending_receipts WHERE owner_id = $1)",
        )
        .bind(owner_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn wait_for_blocked_backends(&self, expected: i64) -> Result<(), TestError> {
        for _ in 0..LOCK_POLLS {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(DISTINCT pid) FROM pg_locks
                 WHERE NOT granted AND pid <> pg_backend_pid() AND pid IN (
                     SELECT pid FROM pg_stat_activity WHERE datname = current_database()
                 )",
            )
            .fetch_one(&self.pool)
            .await?;
            if blocked >= expected {
                return Ok(());
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
        Err(format!("fewer than {expected} backends wait for a lock").into())
    }
}

fn device(owner_id: Uuid) -> Result<DeviceToken, TestError> {
    Ok(DeviceToken::new(format!("{owner_id}-phone"))?)
}

fn receipt(owner_id: Uuid) -> Result<PendingReceipt, TestError> {
    Ok(PendingReceipt {
        ticket: PushTicketId::new(format!("{owner_id}-ticket"))?,
        owner_id,
        token: device(owner_id)?,
        sent_at: NOW,
    })
}

fn reminder(owner_id: Uuid) -> Result<DeliveryClaim, TestError> {
    Ok(DeliveryClaim::new(
        owner_id,
        Date::new(2026, 9, 27)?,
        DeliveryKind::new("daily_reminder")?,
    ))
}

/// Creates an owner table with the present owners and the foreign keys the migrations describe.
async fn add_owner_keys(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "CREATE TABLE owners (id UUID PRIMARY KEY);
         INSERT INTO owners SELECT owner_id FROM push_devices;
         ALTER TABLE push_devices ADD FOREIGN KEY (owner_id)
             REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE push_delivery_claims ADD FOREIGN KEY (owner_id)
             REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE push_pending_receipts ADD FOREIGN KEY (owner_id)
             REFERENCES owners (id) ON DELETE CASCADE;",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn delete_owner_row(
    connection: &mut PgConnection,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(owner_id)
        .execute(connection)
        .await?
        .rows_affected())
}

async fn erase(pool: &PgPool, owner_id: Uuid) -> Result<(u64, u64, u64), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let devices = erase_owner_push_devices(&mut *transaction, owner_id).await?;
    let claims = erase_owner_delivery_claims(&mut *transaction, owner_id).await?;
    let receipts = erase_owner_pending_receipts(&mut *transaction, owner_id).await?;
    transaction.commit().await?;
    Ok((claims, receipts, devices))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_send_that_ends_after_the_erasure_leaves_no_row() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    assert!(
        stores
            .claims
            .claim(reminder(owner_id)?, NOW)
            .await?
            .is_some()
    );
    assert_eq!(erase(&stores.pool, owner_id).await?, (1, 0, 1));

    assert_eq!(
        stores
            .receipts
            .record(vec![receipt(owner_id)?], NOW)
            .await?,
        0
    );
    assert_eq!(stores.claims.claim(reminder(owner_id)?, NOW).await?, None);
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));

    stores
        .registry
        .register(DeviceRegistration::new(
            owner_id,
            device(owner_id)?,
            DevicePlatform::Ios,
            NOW,
        ))
        .await?;
    assert_eq!(
        stores
            .receipts
            .record(vec![receipt(owner_id)?], NOW)
            .await?,
        1,
        "a new registration counts again"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_send_that_ends_during_the_erasure_waits_and_leaves_no_row() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    let mut erasure = stores.pool.begin().await?;
    erase_owner_push_devices(&mut *erasure, owner_id).await?;
    erase_owner_delivery_claims(&mut *erasure, owner_id).await?;
    erase_owner_pending_receipts(&mut *erasure, owner_id).await?;
    let recorder = tokio::spawn({
        let store = stores.receipts.clone();
        let batch = vec![receipt(owner_id)?];
        async move { store.record(batch, NOW).await }
    });
    let claimer = tokio::spawn({
        let store = stores.claims.clone();
        let claim = reminder(owner_id)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    erasure.commit().await?;

    assert_eq!(recorder.await??, 0);
    assert_eq!(claimer.await??, None);
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_deleted_owner_row_does_not_fail_the_batch_of_other_owners() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let deleted = stores.owner_with_device().await?;
    let kept = stores.owner_with_device().await?;
    add_owner_keys(&stores.pool).await?;
    let claims = PostgresDeliveryClaimStore::new(stores.pool.clone());

    let mut erasure = stores.pool.begin().await?;
    delete_owner_row(&mut erasure, deleted).await?;
    let recorder = tokio::spawn({
        let store = stores.receipts.clone();
        let batch = vec![receipt(deleted)?, receipt(kept)?];
        async move { store.record(batch, NOW).await }
    });
    let claimer = tokio::spawn({
        let store = claims.clone();
        let claim = reminder(deleted)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    erasure.commit().await?;

    assert_eq!(recorder.await??, 1, "the other owner's ticket is recorded");
    assert_eq!(claimer.await??, None);
    assert_eq!(
        claims.claim(reminder(deleted)?, NOW).await?,
        None,
        "the key also refuses a claim that starts after the erasure"
    );
    assert!(claims.claim(reminder(kept)?, NOW).await?.is_some());
    assert_eq!(stores.rows_of(deleted).await?, (0, 0));
    assert_eq!(stores.rows_of(kept).await?, (1, 1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_row_written_during_the_erasure_goes_with_it() -> Result<(), TestError> {
    let stores = Stores::start().await?;

    let recorded = stores.owner_with_device().await?;
    let mut same_ticket = stores.pool.begin().await?;
    sqlx::query(
        "INSERT INTO push_pending_receipts (ticket_id, owner_id, token, sent_at, due_at)
         VALUES ($1, $2, 'other', now(), now())",
    )
    .bind(receipt(recorded)?.ticket.as_str())
    .bind(Uuid::now_v7())
    .execute(&mut *same_ticket)
    .await?;
    let recorder = tokio::spawn({
        let store = stores.receipts.clone();
        let batch = vec![receipt(recorded)?];
        async move { store.record(batch, NOW).await }
    });
    stores.wait_for_blocked_backends(1).await?;
    let eraser = tokio::spawn({
        let pool = stores.pool.clone();
        async move { erase(&pool, recorded).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    same_ticket.rollback().await?;
    assert_eq!(recorder.await??, 1);
    assert_eq!(eraser.await??, (0, 1, 1));
    assert_eq!(stores.rows_of(recorded).await?, (0, 0));

    let claimed = stores.owner_with_device().await?;
    let same_claim = hold_claim(&stores.pool, claimed).await?;
    let claimer = tokio::spawn({
        let store = stores.claims.clone();
        let claim = reminder(claimed)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(1).await?;
    let eraser = tokio::spawn({
        let pool = stores.pool.clone();
        async move { erase(&pool, claimed).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    same_claim.rollback().await?;
    assert!(claimer.await??.is_some());
    assert_eq!(eraser.await??, (1, 0, 1));
    assert_eq!(stores.rows_of(claimed).await?, (0, 0));
    Ok(())
}

async fn insert_claim(connection: &mut PgConnection, owner_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO push_delivery_claims (owner_id, local_date, kind, claimed_at)
         VALUES ($1, DATE '2026-09-27', 'daily_reminder', now())",
    )
    .bind(owner_id)
    .execute(connection)
    .await?;
    Ok(())
}

/// Opens a transaction that makes a claim of `owner_id`'s reminder wait, so that the claim holds the
/// owner's lock until the transaction ends.
async fn hold_claim(
    pool: &PgPool,
    owner_id: Uuid,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, TestError> {
    let mut same_claim = pool.begin().await?;
    insert_claim(&mut same_claim, owner_id).await?;
    Ok(same_claim)
}

/// Opens a transaction that makes a registration of `owner_id`'s token wait, so that the
/// registration holds the owner's lock until the transaction ends.
async fn hold_token(
    pool: &PgPool,
    owner_id: Uuid,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, TestError> {
    let mut same_token = pool.begin().await?;
    sqlx::query(
        "INSERT INTO push_devices (token, owner_id, platform, created_at, last_registered_at)
         VALUES ($1, $2, 'ios', now(), now())",
    )
    .bind(device(owner_id)?.expose())
    .bind(Uuid::now_v7())
    .execute(&mut *same_token)
    .await?;
    Ok(same_token)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_registration_that_commits_during_the_erasure_goes_with_it() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    for in_transaction in [true, false] {
        let owner_id = Uuid::now_v7();
        let same_token = hold_token(&stores.pool, owner_id).await?;
        let registration = tokio::spawn({
            let registry = stores.registry.clone();
            let phone =
                DeviceRegistration::new(owner_id, device(owner_id)?, DevicePlatform::Ios, NOW);
            async move { registry.register(phone).await }
        });
        stores.wait_for_blocked_backends(1).await?;
        let eraser = tokio::spawn({
            let pool = stores.pool.clone();
            async move {
                if in_transaction {
                    erase(&pool, owner_id).await.map(|(_, _, devices)| devices)
                } else {
                    erase_owner_push_devices(&pool, owner_id).await
                }
            }
        });
        stores.wait_for_blocked_backends(2).await?;
        same_token.rollback().await?;
        registration.await??;

        assert_eq!(eraser.await??, 1, "in a transaction: {in_transaction}");
        assert_eq!(stores.registry.list_for_owner(owner_id).await?.len(), 0);
        assert_eq!(stores.claims.claim(reminder(owner_id)?, NOW).await?, None);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_order_of_the_calls_in_the_erasure_does_not_matter() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    let other = stores.owner_with_device().await?;
    for owner in [owner_id, other] {
        assert_eq!(stores.receipts.record(vec![receipt(owner)?], NOW).await?, 1);
    }
    let mut erasure = stores.pool.begin().await?;
    assert_eq!(
        erase_owner_pending_receipts(&mut *erasure, owner_id).await?,
        1
    );
    let recorder = tokio::spawn({
        let store = stores.receipts.clone();
        let batch = vec![receipt(owner_id)?];
        async move { store.record(batch, NOW).await }
    });
    let claimer = tokio::spawn({
        let store = stores.claims.clone();
        let claim = reminder(owner_id)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    assert_eq!(
        erase_owner_delivery_claims(&mut *erasure, owner_id).await?,
        0
    );
    assert_eq!(erase_owner_push_devices(&mut *erasure, owner_id).await?, 1);
    erasure.commit().await?;

    assert_eq!(recorder.await??, 0);
    assert_eq!(claimer.await??, None);
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));
    assert_eq!(stores.rows_of(other).await?, (0, 1));
    assert_eq!(stores.registry.list_for_owner(other).await?.len(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_that_commits_during_an_erasure_of_the_claims_first_goes_with_it()
-> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    let same_claim = hold_claim(&stores.pool, owner_id).await?;
    let claimer = tokio::spawn({
        let store = stores.claims.clone();
        let claim = reminder(owner_id)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(1).await?;
    let eraser = tokio::spawn({
        let pool = stores.pool.clone();
        async move {
            let mut erasure = pool.begin().await?;
            let claims = erase_owner_delivery_claims(&mut *erasure, owner_id).await?;
            let devices = erase_owner_push_devices(&mut *erasure, owner_id).await?;
            erasure.commit().await?;
            Ok::<_, sqlx::Error>((claims, devices))
        }
    });
    stores.wait_for_blocked_backends(2).await?;
    same_claim.rollback().await?;
    assert!(claimer.await??.is_some());

    assert_eq!(eraser.await??, (1, 1));
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_owner_without_a_device_claims_unless_the_store_checks_devices() -> Result<(), TestError>
{
    let stores = Stores::start().await?;
    let browser_only = Uuid::now_v7();
    assert_eq!(
        stores.claims.claim(reminder(browser_only)?, NOW).await?,
        None
    );

    let claims = PostgresDeliveryClaimStore::new(stores.pool.clone());
    let claimed = claims.claim(reminder(browser_only)?, NOW).await?;
    assert!(claimed.is_some(), "None would mean that another worker won");
    assert_eq!(claims.claim(reminder(browser_only)?, NOW).await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_that_ends_with_the_owner_row_does_not_deadlock_with_running_writes()
-> Result<(), TestError> {
    let stores = Stores::start().await?;
    let claims = PostgresDeliveryClaimStore::new(stores.pool.clone());
    let owner_id = stores.owner_with_device().await?;
    add_owner_keys(&stores.pool).await?;

    let same_claim = hold_claim(&stores.pool, owner_id).await?;
    let claimer = tokio::spawn({
        let store = claims.clone();
        let claim = reminder(owner_id)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(1).await?;
    let mut erasure = stores.pool.begin().await?;
    let (erased, ()) = tokio::join!(erase_owner_push_devices(&mut *erasure, owner_id), async {
        let blocked = stores.wait_for_blocked_backends(2).await;
        same_claim.rollback().await.expect("rollback");
        blocked.expect("the erasure waits for the claim");
    });
    assert_eq!(erased?, 1);
    assert!(claimer.await??.is_some());
    assert_eq!(
        erase_owner_delivery_claims(&mut *erasure, owner_id).await?,
        1
    );
    assert_eq!(
        erase_owner_pending_receipts(&mut *erasure, owner_id).await?,
        0
    );

    let late_claim = tokio::spawn({
        let claim = reminder(owner_id)?;
        async move { claims.claim(claim, NOW).await }
    });
    let late_registration = tokio::spawn({
        let registry = stores.registry.clone();
        let phone = DeviceRegistration::new(owner_id, device(owner_id)?, DevicePlatform::Ios, NOW);
        async move { registry.register(phone).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    assert_eq!(delete_owner_row(&mut erasure, owner_id).await?, 1);
    erasure.commit().await?;

    assert_eq!(late_claim.await??, None);
    assert!(late_registration.await?.is_err(), "the owner is gone");
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));
    assert_eq!(stores.registry.list_for_owner(owner_id).await?.len(), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erase_call_that_fails_or_is_dropped_leaves_the_transaction_open()
-> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = Uuid::now_v7();

    let mut aborted = stores.pool.begin().await?;
    assert!(
        sqlx::query("SELECT 1 / 0")
            .execute(&mut *aborted)
            .await
            .is_err()
    );
    assert!(
        erase_owner_push_devices(&mut *aborted, owner_id)
            .await
            .is_err()
    );
    assert!(insert_claim(&mut aborted, owner_id).await.is_err());
    aborted.rollback().await?;
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));

    let mut healthy = stores.pool.begin().await?;
    {
        let mut erasure = pin!(erase_owner_push_devices(&mut *healthy, owner_id));
        let first_poll = poll_fn(|context| Poll::Ready(erasure.as_mut().poll(context))).await;
        assert!(first_poll.is_pending());
    }
    insert_claim(&mut healthy, owner_id).await?;
    healthy.rollback().await?;
    assert_eq!(stores.rows_of(owner_id).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_idle_connection_holds_the_lock_until_the_erasure_commits() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    let mut held_row = stores.pool.begin().await?;
    sqlx::query("SELECT 1 FROM push_devices WHERE owner_id = $1 FOR UPDATE")
        .bind(owner_id)
        .execute(&mut *held_row)
        .await?;
    let erased = tokio::spawn({
        let pool = stores.pool.clone();
        async move {
            let mut connection = pool.acquire().await?;
            erase_owner_push_devices(&mut *connection, owner_id).await
        }
    });
    stores.wait_for_blocked_backends(1).await?;
    let tablet = DeviceToken::new(format!("{owner_id}-tablet"))?;
    let registered = tokio::spawn({
        let registry = stores.registry.clone();
        let tablet = DeviceRegistration::new(owner_id, tablet, DevicePlatform::Ios, NOW);
        async move { registry.register(tablet).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    held_row.commit().await?;
    assert_eq!(erased.await??, 1);
    registered.await??;
    assert_eq!(stores.registry.list_for_owner(owner_id).await?.len(), 1);
    Ok(())
}

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("logs").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_slow_erasure_does_not_log_whose_data_it_deletes() -> Result<(), TestError> {
    let stores = Stores::start().await?;
    let owner_id = stores.owner_with_device().await?;
    let every_statement_is_slow = PgConnectOptions::from_str(stores.container.connection_url())?
        .log_slow_statements("warn".parse()?, Duration::ZERO);
    let pool = PgPool::connect_with(every_statement_is_slow).await?;
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = baukit_test::capture_default(subscriber);
    assert_eq!(erase(&pool, owner_id).await?, (0, 0, 1));
    drop(guard);

    let logged = String::from_utf8(logs.0.lock().expect("logs").clone())?;
    for table in [
        "push_devices",
        "push_delivery_claims",
        "push_pending_receipts",
    ] {
        assert!(logged.contains(&format!("DELETE FROM {table}")), "{logged}");
    }
    for owner in [owner_id.to_string(), owner_id.simple().to_string()] {
        assert!(!logged.contains(&owner), "{logged}");
    }
    Ok(())
}
