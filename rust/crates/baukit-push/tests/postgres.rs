#![cfg(test)]
use std::{collections::BTreeSet, error::Error, num::NonZeroU32, path::PathBuf};

use baukit_push::{
    ClaimToken, DeliveryClaim, DeliveryClaimStore, DeliveryKind, DevicePlatform,
    DeviceRegistration, DeviceRegistry, DeviceTimeZone, DeviceToken, FakePushSender,
    MAX_DEVICE_TOKEN_LENGTH, MAX_PUSH_TICKET_ID_LENGTH, PendingReceipt, PendingReceiptStore,
    PostgresDeliveryClaimStore, PostgresDeviceRegistry, PostgresPendingReceiptStore,
    PushDeliveryStatus, PushMessage, PushOutcome, PushReceipt, PushRejection, PushSender,
    PushTicketId, RECEIPT_POLL_DELAY, RECEIPT_RETENTION, ReceiptPoll, erase_owner_delivery_claims,
    erase_owner_pending_receipts, erase_owner_push_devices, poll_pending_receipts,
    purge_delivery_claims, purges,
};
use baukit_test::PostgresTestContainer;
use jiff::{SignedDuration, Timestamp, civil::Date};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const CAP: NonZeroU32 = NonZeroU32::new(3).expect("three is not zero");
const SINGLE_DEVICE_CAP: NonZeroU32 = NonZeroU32::new(1).expect("one is not zero");
const TEST_GATE_KEY_HIGH: i32 = 9_988;
const TEST_GATE_KEY_LOW: i32 = 7_766;
const CONCURRENT_REGISTRATIONS: usize = 16;
const CONCURRENT_OWNERS: usize = 8;
const CONCURRENT_CLAIMS: usize = 10;
const PURGE_BATCH: NonZeroU32 = NonZeroU32::new(1).expect("one is not zero");
const CONCURRENT_POLLERS: usize = 6;
const POLL_LIMIT: NonZeroU32 = NonZeroU32::new(10).expect("ten is not zero");

fn at(minutes: i64) -> Timestamp {
    jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant")
        + SignedDuration::from_mins(minutes)
}

fn date(day: i8) -> Date {
    jiff::civil::Date::new(2026, 9, day).expect("valid test date")
}

fn token(value: &str) -> DeviceToken {
    DeviceToken::new(value).expect("valid test token")
}

fn registration(owner_id: Uuid, value: &str, minutes: i64) -> DeviceRegistration {
    DeviceRegistration::new(owner_id, token(value), DevicePlatform::Ios, at(minutes))
}

fn dead(value: &str) -> PushOutcome {
    PushOutcome {
        token: token(value),
        status: PushDeliveryStatus::Rejected(PushRejection::DeviceNotRegistered),
    }
}

async fn fixture() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    sqlx::raw_sql(
        "CREATE TABLE owners (id UUID PRIMARY KEY);
         ALTER TABLE push_devices
             ADD CONSTRAINT push_devices_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE push_delivery_claims
             ADD CONSTRAINT push_delivery_claims_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;
         ALTER TABLE push_pending_receipts
             ADD CONSTRAINT push_pending_receipts_owner_fk
             FOREIGN KEY (owner_id) REFERENCES owners (id) ON DELETE CASCADE;",
    )
    .execute(&pool)
    .await?;
    Ok((fixture, pool))
}

async fn owner(pool: &PgPool) -> Result<Uuid, TestError> {
    let owner_id = Uuid::now_v7();
    sqlx::query("INSERT INTO owners (id) VALUES ($1)")
        .bind(owner_id)
        .execute(pool)
        .await?;
    Ok(owner_id)
}

async fn owner_with_devices(pool: &PgPool, tokens: &[&str]) -> Result<Uuid, TestError> {
    let owner_id = owner(pool).await?;
    sqlx::query(
        "INSERT INTO push_devices (token, owner_id, platform, created_at, last_registered_at)
         SELECT token, $1, 'ios', now(), now() FROM UNNEST($2::text[]) AS t(token)",
    )
    .bind(owner_id)
    .bind(tokens)
    .execute(pool)
    .await?;
    Ok(owner_id)
}

async fn tokens(
    registry: &PostgresDeviceRegistry,
    owner_id: Uuid,
) -> Result<Vec<String>, TestError> {
    Ok(registry
        .list_for_owner(owner_id)
        .await?
        .iter()
        .map(|device| device.token.expose().to_owned())
        .collect())
}

async fn device_count(pool: &PgPool) -> Result<i64, TestError> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM push_devices")
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_device_registers_refreshes_and_unregisters_for_its_owner_only() -> Result<(), TestError>
{
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    let longest = "t".repeat(MAX_DEVICE_TOKEN_LENGTH);

    registry
        .register(registration(alice, &longest, 1).with_time_zone(DeviceTimeZone::new("UTC")?))
        .await?;
    registry
        .register(
            DeviceRegistration::new(alice, token(&longest), DevicePlatform::Android, at(5))
                .with_time_zone(DeviceTimeZone::new("Europe/Berlin")?),
        )
        .await?;
    registry.register(registration(alice, "stale", 3)).await?;

    let devices = registry.list_for_owner(alice).await?;
    assert_eq!(devices.len(), 2);
    let refreshed = &devices[0];
    assert_eq!(refreshed.token.expose(), longest);
    assert_eq!(refreshed.platform, DevicePlatform::Android);
    assert_eq!(
        refreshed.time_zone.as_ref().map(DeviceTimeZone::as_str),
        Some("Europe/Berlin")
    );
    assert_eq!(refreshed.created_at, at(1));
    assert_eq!(refreshed.last_registered_at, at(5));

    registry.register(registration(alice, "stale", 2)).await?;
    let stale = &registry.list_for_owner(alice).await?[1];
    assert_eq!(
        stale.last_registered_at,
        at(3),
        "a late refresh never moves time back"
    );

    assert!(!registry.unregister(bob, token("stale")).await?);
    assert!(registry.unregister(alice, token("stale")).await?);
    assert!(!registry.unregister(alice, token("stale")).await?);
    assert_eq!(tokens(&registry, alice).await?, [longest]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_cap_evicts_the_oldest_device_deterministically() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone()).with_devices_per_owner(CAP);
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    registry.register(registration(bob, "bob", 0)).await?;

    registry.register(registration(alice, "a", 1)).await?;
    registry.register(registration(alice, "c", 2)).await?;
    registry.register(registration(alice, "b", 2)).await?;
    registry.register(registration(alice, "a", 3)).await?;
    let outcome = registry.register(registration(alice, "d", 4)).await?;
    assert_eq!(outcome.evicted, 1);
    assert_eq!(
        tokens(&registry, alice).await?,
        ["d", "a", "c"],
        "equal instants evict the lower token first"
    );

    let skewed = registry.register(registration(alice, "e", -10)).await?;
    assert_eq!(skewed.evicted, 1);
    assert_eq!(
        tokens(&registry, alice).await?,
        ["d", "a", "e"],
        "the device being registered is never evicted, even with an older clock"
    );
    assert_eq!(tokens(&registry, bob).await?, ["bob"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_registrations_never_overshoot_the_cap() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone()).with_devices_per_owner(CAP);
    let alice = owner(&pool).await?;

    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..CONCURRENT_REGISTRATIONS {
        let registry = registry.clone();
        tasks.spawn(async move {
            let minutes = i64::try_from(index).expect("small index");
            registry
                .register(registration(alice, &format!("device-{index}"), minutes))
                .await
        });
    }
    let mut evicted = 0;
    while let Some(outcome) = tasks.join_next().await {
        evicted += outcome??.evicted;
    }

    let remaining = registry.list_for_owner(alice).await?.len();
    assert_eq!(remaining, usize::try_from(CAP.get())?);
    assert_eq!(
        evicted,
        u64::try_from(CONCURRENT_REGISTRATIONS - remaining)?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn rotation_replaces_the_predecessor_and_survives_a_race() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone()).with_devices_per_owner(CAP);
    let alice = owner(&pool).await?;
    for (value, minutes) in [("a", 1), ("b", 2), ("c", 3)] {
        registry
            .register(registration(alice, value, minutes))
            .await?;
    }

    let at_cap = registry
        .rotate(token("a"), registration(alice, "a2", 4))
        .await?;
    assert_eq!(
        at_cap.evicted, 0,
        "rotating at the cap keeps every other device"
    );
    assert_eq!(tokens(&registry, alice).await?, ["a2", "c", "b"]);

    let (left, right) = tokio::join!(
        registry.rotate(token("a2"), registration(alice, "left", 5)),
        registry.rotate(token("a2"), registration(alice, "right", 5)),
    );
    left?;
    right?;
    let after_race = tokens(&registry, alice).await?;
    assert!(!after_race.contains(&"a2".to_owned()));
    assert!(after_race.contains(&"left".to_owned()) && after_race.contains(&"right".to_owned()));
    assert_eq!(after_race.len(), usize::try_from(CAP.get())?);

    let retried = registry
        .rotate(token("a2"), registration(alice, "right", 6))
        .await?;
    assert_eq!(retried.evicted, 0, "a retried rotation is a refresh");
    assert_eq!(tokens(&registry, alice).await?, after_race);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_shared_token_ends_with_exactly_one_owner() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let mut owners = Vec::with_capacity(CONCURRENT_OWNERS);
    for _ in 0..CONCURRENT_OWNERS {
        owners.push(owner(&pool).await?);
    }

    let mut tasks = tokio::task::JoinSet::new();
    for (index, owner_id) in owners.iter().copied().enumerate() {
        let registry = registry.clone();
        tasks.spawn(async move {
            let minutes = i64::try_from(index).expect("small index");
            registry
                .register(registration(owner_id, "shared-device", minutes))
                .await
        });
    }
    while let Some(outcome) = tasks.join_next().await {
        outcome??;
    }

    assert_eq!(device_count(&pool).await?, 1);
    let mut holders = BTreeSet::new();
    for owner_id in &owners {
        if !registry.list_for_owner(*owner_id).await?.is_empty() {
            holders.insert(*owner_id);
        }
    }
    assert_eq!(holders.len(), 1);

    let holder = *holders.first().expect("one holder");
    let newcomer = owners
        .iter()
        .copied()
        .find(|owner_id| *owner_id != holder)
        .expect("a second owner");
    registry
        .register(registration(newcomer, "shared-device", 100))
        .await?;
    let moved = registry.list_for_owner(newcomer).await?;
    assert_eq!(moved[0].created_at, at(100), "a moved token starts fresh");
    assert!(registry.list_for_owner(holder).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_dead_token_receipt_removes_the_token_in_one_call() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let (alice, bob) = (owner(&pool).await?, owner(&pool).await?);
    registry.register(registration(alice, "gone", 1)).await?;
    registry.register(registration(alice, "alive", 1)).await?;
    registry
        .register(registration(bob, "reinstalled", 1))
        .await?;

    let sent_at = at(5);
    registry
        .register(registration(bob, "reinstalled", 6))
        .await?;
    let removed = registry
        .invalidate_dead_tokens(
            &[
                dead("gone"),
                dead("gone"),
                dead("reinstalled"),
                dead("never-registered"),
                PushOutcome {
                    token: token("alive"),
                    status: PushDeliveryStatus::Rejected(PushRejection::MessageTooBig),
                },
            ],
            sent_at,
        )
        .await?;

    assert_eq!(removed, 1);
    assert_eq!(tokens(&registry, alice).await?, ["alive"]);
    assert_eq!(
        tokens(&registry, bob).await?,
        ["reinstalled"],
        "a registration after the send outlives the receipt"
    );
    assert_eq!(
        registry
            .invalidate_dead_tokens(&[dead("gone")], sent_at)
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn account_erasure_removes_every_device_claim_and_pending_ticket() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let claims = PostgresDeliveryClaimStore::new(pool.clone());
    let receipts = PostgresPendingReceiptStore::new(pool.clone());
    let kind = DeliveryKind::new("daily_reminder")?;
    let (alice, bob, carol) = (
        owner(&pool).await?,
        owner(&pool).await?,
        owner(&pool).await?,
    );
    for owner_id in [alice, bob, carol] {
        for device in ["phone", "tablet"] {
            registry
                .register(registration(owner_id, &format!("{owner_id}-{device}"), 1))
                .await?;
        }
        claims
            .claim(DeliveryClaim::new(owner_id, date(27), kind.clone()), at(0))
            .await?;
        receipts
            .record(
                vec![pending(
                    owner_id,
                    &format!("{owner_id}-ticket"),
                    &format!("{owner_id}-phone"),
                    1,
                )],
                at(16),
            )
            .await?;
    }

    assert_eq!(registry.erase_owner(alice).await?, 2);
    assert!(registry.list_for_owner(alice).await?.is_empty());
    assert_eq!(receipts.erase_owner(alice).await?, 1);

    let mut transaction = pool.begin().await?;
    assert_eq!(erase_owner_push_devices(&mut *transaction, bob).await?, 2);
    assert_eq!(
        erase_owner_delivery_claims(&mut *transaction, bob).await?,
        1
    );
    assert_eq!(
        erase_owner_pending_receipts(&mut *transaction, bob).await?,
        1
    );
    transaction.commit().await?;

    sqlx::query("DELETE FROM owners WHERE id = $1")
        .bind(carol)
        .execute(&pool)
        .await?;
    assert_eq!(device_count(&pool).await?, 0);
    let remaining_claims: i64 = sqlx::query_scalar("SELECT count(*) FROM push_delivery_claims")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        remaining_claims, 1,
        "only the port-erased owner's claim is left"
    );
    assert!(
        stored_tickets(&pool).await?.is_empty(),
        "no pending ticket outlives its owner"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_daily_claim_has_exactly_one_winner_until_released() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let claims = PostgresDeliveryClaimStore::new(pool.clone());
    let alice = owner_with_devices(&pool, &["phone"]).await?;
    let claim = DeliveryClaim::new(alice, date(27), DeliveryKind::new("training_reminder")?);

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..CONCURRENT_CLAIMS {
        let claims = claims.clone();
        let claim = claim.clone();
        tasks.spawn(async move { claims.claim(claim, at(0)).await });
    }
    let mut winners = Vec::new();
    while let Some(won) = tasks.join_next().await {
        winners.extend(won??);
    }
    assert_eq!(winners.len(), 1);
    let first = winners[0];

    let other_kind = DeliveryClaim::new(alice, date(27), DeliveryKind::new("weekly_summary")?);
    let next_day = DeliveryClaim::new(alice, date(28), claim.kind.clone());
    assert!(claims.claim(other_kind, at(0)).await?.is_some());
    assert!(claims.claim(next_day, at(0)).await?.is_some());

    assert!(!claims.release(claim.clone(), ClaimToken::new()).await?);
    assert!(claims.release(claim.clone(), first).await?);
    assert!(!claims.release(claim.clone(), first).await?);
    let second = claims
        .claim(claim.clone(), at(1))
        .await?
        .ok_or("the released claim is free again")?;
    assert!(
        !claims.release(claim.clone(), first).await?,
        "a stale claimer's release is a no-op"
    );
    assert!(claims.claim(claim.clone(), at(2)).await?.is_none());
    assert!(claims.release(claim, second).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn old_claims_purge_in_bounded_batches() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let claims = PostgresDeliveryClaimStore::new(pool.clone());
    let alice = owner_with_devices(&pool, &["phone"]).await?;
    let kind = DeliveryKind::new("daily_reminder")?;
    for day in [24, 25, 26, 27] {
        claims
            .claim(DeliveryClaim::new(alice, date(day), kind.clone()), at(0))
            .await?;
    }

    let mut purged = Vec::new();
    loop {
        let deleted = claims.purge(date(26), PURGE_BATCH).await?;
        purged.push(deleted);
        if deleted < u64::from(PURGE_BATCH.get()) {
            break;
        }
    }
    assert_eq!(purged, [1, 1, 0]);
    let kept: Vec<Date> =
        sqlx::query_scalar("SELECT local_date FROM push_delivery_claims ORDER BY local_date")
            .fetch_all(&pool)
            .await?
            .into_iter()
            .map(jiff_sqlx::Date::to_jiff)
            .collect();
    assert_eq!(kept, [date(26), date(27)]);

    let mut transaction = pool.begin().await?;
    assert_eq!(
        purge_delivery_claims(&mut *transaction, date(28), PURGE_BATCH).await?,
        1
    );
    transaction.rollback().await?;
    assert_eq!(claims.purge(date(28), PURGE_BATCH).await?, 1);
    Ok(())
}

fn ticket(value: &str) -> PushTicketId {
    PushTicketId::new(value).expect("valid test ticket")
}

fn pending(
    owner_id: Uuid,
    ticket_id: &str,
    token_value: &str,
    sent_minutes: i64,
) -> PendingReceipt {
    PendingReceipt {
        ticket: ticket(ticket_id),
        owner_id,
        token: token(token_value),
        sent_at: at(sent_minutes),
    }
}

fn ticket_ids(receipts: &[PendingReceipt]) -> Vec<String> {
    receipts
        .iter()
        .map(|receipt| receipt.ticket.as_str().to_owned())
        .collect()
}

async fn stored_tickets(pool: &PgPool) -> Result<Vec<String>, TestError> {
    Ok(
        sqlx::query_scalar("SELECT ticket_id FROM push_pending_receipts ORDER BY ticket_id")
            .fetch_all(pool)
            .await?,
    )
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pending_receipts_round_trip_and_come_due_again_after_a_take() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let store = PostgresPendingReceiptStore::new(pool.clone());
    let longest_ticket = "t".repeat(MAX_PUSH_TICKET_ID_LENGTH);
    let longest_token = "d".repeat(MAX_DEVICE_TOKEN_LENGTH);
    let alice = owner_with_devices(&pool, &[&longest_token, "token-b", "other", "token-c"]).await?;

    let recorded = store
        .record(
            vec![
                pending(alice, &longest_ticket, &longest_token, 0),
                pending(alice, "b", "token-b", 0),
                pending(alice, "b", "token-b", 0),
            ],
            at(15),
        )
        .await?;
    assert_eq!(recorded, 2);
    assert_eq!(
        store
            .record(vec![pending(alice, "b", "other", 9)], at(99))
            .await?,
        0,
        "a recorded ticket is left unchanged"
    );
    store
        .record(vec![pending(alice, "c", "token-c", 5)], at(20))
        .await?;

    assert!(store.take_due(at(14), at(30), POLL_LIMIT).await?.is_empty());
    let first = store.take_due(at(15), at(30), POLL_LIMIT).await?;
    let mut first_ids = ticket_ids(&first);
    first_ids.sort();
    assert_eq!(first_ids, ["b".to_owned(), longest_ticket.clone()]);
    let longest = first
        .iter()
        .find(|receipt| receipt.ticket.as_str() == longest_ticket)
        .expect("the longest ticket was taken");
    assert_eq!(longest.token.expose(), longest_token);
    assert_eq!(longest.sent_at, at(0));
    assert_eq!(longest.owner_id, alice);

    assert_eq!(
        ticket_ids(&store.take_due(at(25), at(40), POLL_LIMIT).await?),
        ["c"],
        "taken tickets wait for their retry instant"
    );
    assert_eq!(store.take_due(at(30), at(45), POLL_LIMIT).await?.len(), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_pollers_take_disjoint_batches() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let store = PostgresPendingReceiptStore::new(pool.clone());
    let tokens = (0..CONCURRENT_POLLERS * 2)
        .map(|index| format!("token-{index}"))
        .collect::<Vec<_>>();
    let alice = owner_with_devices(
        &pool,
        &tokens.iter().map(String::as_str).collect::<Vec<_>>(),
    )
    .await?;
    let tickets = tokens
        .iter()
        .enumerate()
        .map(|(index, token)| pending(alice, &format!("ticket-{index:02}"), token, 0))
        .collect::<Vec<_>>();
    store.record(tickets, at(0)).await?;

    let batch = NonZeroU32::new(2).expect("two is not zero");
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..CONCURRENT_POLLERS {
        let store = store.clone();
        tasks.spawn(async move { store.take_due(at(1), at(30), batch).await });
    }
    let mut taken = Vec::new();
    while let Some(batch) = tasks.join_next().await {
        taken.extend(ticket_ids(&batch??));
    }
    let distinct = taken.iter().collect::<BTreeSet<_>>();
    assert_eq!(distinct.len(), taken.len(), "no ticket was taken twice");
    assert_eq!(taken.len(), CONCURRENT_POLLERS * 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn settled_and_expired_receipts_are_deleted() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let store = PostgresPendingReceiptStore::new(pool.clone());
    let alice = owner_with_devices(&pool, &["token-a", "token-b", "token-c", "token-d"]).await?;
    store
        .record(
            vec![
                pending(alice, "a", "token-a", 0),
                pending(alice, "b", "token-b", 1),
                pending(alice, "c", "token-c", 2),
                pending(alice, "d", "token-d", 3),
            ],
            at(0),
        )
        .await?;

    assert_eq!(store.delete(vec![ticket("a"), ticket("unknown")]).await?, 1);
    assert_eq!(store.delete(Vec::new()).await?, 0);

    let mut purged = Vec::new();
    loop {
        let deleted = store.purge(at(3), PURGE_BATCH).await?;
        purged.push(deleted);
        if deleted < u64::from(PURGE_BATCH.get()) {
            break;
        }
    }
    assert_eq!(purged, [1, 1, 0]);
    assert_eq!(stored_tickets(&pool).await?, ["d"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_deferred_poll_invalidates_a_late_dead_token() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let pending_receipts = PostgresPendingReceiptStore::new(pool.clone());
    let sender = FakePushSender::new();
    let alice = owner(&pool).await?;
    let names = ["fine", "gone", "reinstalled", "slow"];
    for name in names {
        registry.register(registration(alice, name, 0)).await?;
        sender.accept_without_receipt(token(name)).await;
    }

    let sent_at = at(1);
    let outcomes = sender
        .send(
            names
                .iter()
                .map(|name| PushMessage::new(token(name), "Reminder", "Body"))
                .collect(),
        )
        .await?;
    assert_eq!(
        pending_receipts
            .record_accepted(alice, &outcomes, sent_at)
            .await?,
        4
    );

    let dead = PushReceipt::Rejected(PushRejection::DeviceNotRegistered);
    sender
        .settle_receipt(token("fine"), PushReceipt::Delivered)
        .await;
    sender.settle_receipt(token("gone"), dead.clone()).await;
    sender.settle_receipt(token("reinstalled"), dead).await;
    registry
        .register(registration(alice, "reinstalled", 10))
        .await?;

    let due_at = sent_at + RECEIPT_POLL_DELAY;
    let poll =
        poll_pending_receipts(&sender, &pending_receipts, &registry, due_at, POLL_LIMIT).await?;
    assert_eq!(
        poll,
        ReceiptPoll {
            taken: 4,
            settled: 3,
            invalidated: 1
        }
    );
    let mut remaining = tokens(&registry, alice).await?;
    remaining.sort();
    assert_eq!(remaining, ["fine", "reinstalled", "slow"]);
    assert_eq!(stored_tickets(&pool).await?.len(), 1);

    let again =
        poll_pending_receipts(&sender, &pending_receipts, &registry, due_at, POLL_LIMIT).await?;
    assert_eq!(again.taken, 0, "the unsettled ticket waits a full delay");
    assert_eq!(
        pending_receipts
            .purge(due_at + RECEIPT_RETENTION, POLL_LIMIT)
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn batches_keep_their_limit_under_a_nested_loop() -> Result<(), TestError> {
    let (container, pool) = fixture().await?;
    let options = baukit_test::nested_loop_connect_options(container.connection_url())?;
    let nested = PgPool::connect_with(options).await?;
    let alice = owner_with_devices(&pool, &["a", "b", "c"]).await?;
    sqlx::query(
        "INSERT INTO push_delivery_claims (owner_id, local_date, kind, claimed_at)
         SELECT $1, DATE '2026-09-01' + day, 'reminder', now() FROM generate_series(0, 2) AS day",
    )
    .bind(alice)
    .execute(&pool)
    .await?;
    for expected in [1, 1, 1, 0] {
        assert_eq!(
            purge_delivery_claims(&nested, date(28), PURGE_BATCH).await?,
            expected
        );
    }

    let store = PostgresPendingReceiptStore::new(nested);
    let receipts = ["a", "b", "c"].map(|name| pending(alice, name, name, 0));
    store.record(receipts.to_vec(), at(0)).await?;
    for expected in ["a", "b", "c"] {
        let taken = store.take_due(at(1), at(30), PURGE_BATCH).await?;
        assert_eq!(ticket_ids(&taken), [expected]);
    }
    for expected in [1, 1, 1, 0] {
        assert_eq!(store.purge(at(1), PURGE_BATCH).await?, expected);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn maintenance_purges_delete_only_expired_claims_and_receipts() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let claims = PostgresDeliveryClaimStore::new(pool.clone());
    let receipts = PostgresPendingReceiptStore::new(pool.clone());
    let alice = owner_with_devices(&pool, &["token-expired", "token-fresh"]).await?;
    let kind = DeliveryKind::new("daily_reminder")?;
    let now = at(0);

    for local_date in [
        Date::new(2026, 8, 27)?,
        Date::new(2026, 8, 28)?,
        Date::new(2026, 9, 20)?,
    ] {
        claims
            .claim(DeliveryClaim::new(alice, local_date, kind.clone()), now)
            .await?;
    }

    let expired = PendingReceipt {
        ticket: ticket("expired"),
        owner_id: alice,
        token: token("token-expired"),
        sent_at: now - RECEIPT_RETENTION - SignedDuration::from_mins(1),
    };
    let fresh = PendingReceipt {
        ticket: ticket("fresh"),
        owner_id: alice,
        token: token("token-fresh"),
        sent_at: now - RECEIPT_RETENTION,
    };
    receipts.record(vec![expired, fresh], now).await?;

    let list = purges(&pool);
    assert_eq!(
        list.tables().collect::<Vec<_>>(),
        ["push_delivery_claims", "push_pending_receipts"]
    );
    for purge in list.as_slice() {
        let batch = purge.batch(now).await?;
        assert_eq!(batch.deleted, 1, "{}", purge.table());
        assert!(!batch.more, "{}", purge.table());
    }

    let kept_claims: Vec<Date> =
        sqlx::query_scalar("SELECT local_date FROM push_delivery_claims ORDER BY local_date")
            .fetch_all(&pool)
            .await?
            .into_iter()
            .map(jiff_sqlx::Date::to_jiff)
            .collect();
    assert_eq!(
        kept_claims,
        [Date::new(2026, 8, 28)?, Date::new(2026, 9, 20)?]
    );
    assert_eq!(stored_tickets(&pool).await?, ["fresh"]);
    Ok(())
}

async fn install_slow_insert_gate(pool: &PgPool) -> Result<(), TestError> {
    sqlx::raw_sql(
        "CREATE FUNCTION hold_slow_insert() RETURNS trigger AS $$
         BEGIN
             IF NEW.token = 'slow' THEN
                 PERFORM pg_advisory_xact_lock(9988, 7766);
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql;
         CREATE TRIGGER hold_slow_insert
             AFTER INSERT ON push_devices
             FOR EACH ROW EXECUTE FUNCTION hold_slow_insert();",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn has_gate_waiter(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_locks
             WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database())
               AND locktype = 'advisory'
               AND NOT granted
               AND objsubid = 2
               AND classid = $1::oid
               AND objid = $2::oid
         )",
    )
    .bind(TEST_GATE_KEY_HIGH)
    .bind(TEST_GATE_KEY_LOW)
    .fetch_one(pool)
    .await
}

async fn has_owner_lock_waiter(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pg_locks
             WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database())
               AND locktype = 'advisory'
               AND NOT granted
               AND objsubid = 1
         )",
    )
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_registrations_for_one_owner_serialize_on_the_owner_lock()
-> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let registry =
        PostgresDeviceRegistry::new(pool.clone()).with_devices_per_owner(SINGLE_DEVICE_CAP);
    let alice = owner(&pool).await?;
    install_slow_insert_gate(&pool).await?;

    let mut gate = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(TEST_GATE_KEY_HIGH)
        .bind(TEST_GATE_KEY_LOW)
        .execute(&mut *gate)
        .await?;

    let first = tokio::spawn({
        let registry = registry.clone();
        async move { registry.register(registration(alice, "slow", 1)).await }
    });

    let mut first_at_gate = false;
    for _ in 0..400 {
        if has_gate_waiter(&pool).await? {
            first_at_gate = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    if !first_at_gate {
        gate.rollback().await?;
        let _ = first.await;
        return Err("first registration did not reach the test gate".into());
    }

    let second = tokio::spawn({
        let registry = registry.clone();
        async move { registry.register(registration(alice, "fast", 2)).await }
    });

    let mut second_waited = false;
    for _ in 0..400 {
        if second.is_finished() {
            break;
        }
        if has_owner_lock_waiter(&pool).await? {
            second_waited = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    gate.rollback().await?;
    let first_outcome = first.await??;
    let second_outcome = second.await??;

    assert!(
        second_waited,
        "concurrent registration for the same owner must wait on the owner advisory lock"
    );
    assert_eq!(first_outcome.evicted, 0);
    assert_eq!(second_outcome.evicted, 1);
    assert_eq!(tokens(&registry, alice).await?, ["fast"]);
    Ok(())
}
