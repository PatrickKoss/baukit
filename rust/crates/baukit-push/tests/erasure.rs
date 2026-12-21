#![cfg(test)]
//! A push send may still run while its owner's account is erased. Whatever finishes last, no claim
//! and no pending ticket of the owner may stay behind, because a ticket holds a device token.

use std::{error::Error, path::PathBuf, time::Duration};

use baukit_push::{
    DeliveryClaim, DeliveryClaimStore, DeliveryKind, DevicePlatform, DeviceRegistration,
    DeviceRegistry, DeviceToken, PendingReceipt, PendingReceiptStore, PostgresDeliveryClaimStore,
    PostgresDeviceRegistry, PostgresPendingReceiptStore, PushTicketId, erase_owner_delivery_claims,
    erase_owner_pending_receipts, erase_owner_push_devices,
};
use baukit_test::PostgresTestContainer;
use jiff::{Timestamp, civil::Date};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
const LOCK_POLL: Duration = Duration::from_millis(10);
const LOCK_POLLS: u32 = 1_000;

struct Stores {
    _container: PostgresTestContainer,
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
            claims: PostgresDeliveryClaimStore::new(pool.clone()),
            receipts: PostgresPendingReceiptStore::new(pool.clone()),
            _container: container,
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
                 WHERE NOT granted AND pid <> pg_backend_pid()",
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
    .execute(&stores.pool)
    .await?;

    let mut erasure = stores.pool.begin().await?;
    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(deleted)
        .execute(&mut *erasure)
        .await?;
    let recorder = tokio::spawn({
        let store = stores.receipts.clone();
        let batch = vec![receipt(deleted)?, receipt(kept)?];
        async move { store.record(batch, NOW).await }
    });
    let claimer = tokio::spawn({
        let store = stores.claims.clone();
        let claim = reminder(deleted)?;
        async move { store.claim(claim, NOW).await }
    });
    stores.wait_for_blocked_backends(2).await?;
    erasure.commit().await?;

    assert_eq!(recorder.await??, 1, "the other owner's ticket is recorded");
    assert_eq!(claimer.await??, None);
    assert_eq!(stores.rows_of(deleted).await?, (0, 0));
    assert_eq!(stores.rows_of(kept).await?, (0, 1));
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
    let mut same_claim = stores.pool.begin().await?;
    sqlx::query(
        "INSERT INTO push_delivery_claims (owner_id, local_date, kind, claimed_at)
         VALUES ($1, DATE '2026-09-27', 'daily_reminder', now())",
    )
    .bind(claimed)
    .execute(&mut *same_claim)
    .await?;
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
