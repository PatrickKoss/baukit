#![cfg(test)]
#![cfg(feature = "trace-validation")]
//! Three workers share one delivery claim, as scheduled sends do: claim, send, and release only
//! what the provider certainly did not take. A release may lose its answer, and the worker then
//! repeats it. Every second seed erases the owner, after a send ended and before its ticket is
//! recorded, or late in the day. Every fourth seed claims without the device check. Each seed writes `SendOnce/<test>-<seed>.ndjson` under
//! `BAUKIT_TRACE_DIR`, which `models/trace-check.sh` checks against `SendOnceTrace.tla`.

use std::{error::Error, num::NonZeroU32, path::PathBuf};

use baukit_push::{
    ClaimToken, DeliveryClaim, DeliveryClaimStore, DeliveryKind, DevicePlatform,
    DeviceRegistration, DeviceRegistry, DeviceToken, MemoryDeliveryClaimStore,
    MemoryDeviceRegistry, MemoryPendingReceiptStore, PendingReceipt, PendingReceiptStore,
    PostgresDeliveryClaimStore, PostgresDeviceRegistry, PostgresPendingReceiptStore, PushTicketId,
    erase_owner_delivery_claims, erase_owner_pending_receipts, erase_owner_push_devices,
};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink, trace_event};
use jiff::{Timestamp, civil::Date};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const MODEL: &str = "SendOnce";
const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
const SEEDS: u64 = 24;
const STEPS: usize = 40;
const LAST_STEP_BEFORE_ERASURE: usize = 30;
const PURGE_LIMIT: NonZeroU32 = NonZeroU32::new(10).expect("ten is not zero");

#[tokio::test]
async fn memory_claims_trace_matches_the_model() -> Result<(), TestError> {
    let mut accepted = 0;
    for seed in 1..=SEEDS {
        let registry = MemoryDeviceRegistry::new();
        let guarded = checks_devices(seed);
        let claims = MemoryDeliveryClaimStore::new();
        let claims = if guarded {
            claims.with_device_check(registry.clone())
        } else {
            claims
        };
        let receipts = MemoryPendingReceiptStore::new().with_registry(registry.clone());
        let rows = MemoryRows {
            registry: registry.clone(),
            claims: claims.clone(),
            receipts: receipts.clone(),
        };
        accepted += run_day(
            "send_once_memory",
            seed,
            &registry,
            GuardedClaims {
                store: &claims,
                guarded,
            },
            &receipts,
            &rows,
        )
        .await?;
    }
    assert!(accepted > 0, "no seed sent a message");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_claims_trace_matches_the_model() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let registry = PostgresDeviceRegistry::new(pool.clone());
    let receipts = PostgresPendingReceiptStore::new(pool.clone());
    let rows = PostgresRows(pool.clone());
    let mut accepted = 0;
    for seed in 1..=SEEDS {
        let guarded = checks_devices(seed);
        let claims = PostgresDeliveryClaimStore::new(pool.clone());
        let claims = if guarded {
            claims.with_device_check()
        } else {
            claims
        };
        accepted += run_day(
            "send_once_postgres",
            seed,
            &registry,
            GuardedClaims {
                store: &claims,
                guarded,
            },
            &receipts,
            &rows,
        )
        .await?;
    }
    assert!(accepted > 0, "no seed sent a message");
    Ok(())
}

/// Every fourth seed runs without the device check. Those seeds erase the owner too.
fn checks_devices(seed: u64) -> bool {
    !seed.is_multiple_of(4)
}

struct GuardedClaims<'a, C> {
    store: &'a C,
    guarded: bool,
}

/// Reads and erases what one adapter family stores for an owner.
trait OwnerRows {
    async fn has_claim(&self, claim: &DeliveryClaim) -> Result<bool, TestError>;
    async fn has_ticket(&self, owner_id: Uuid) -> Result<bool, TestError>;
    async fn erase(&self, owner_id: Uuid) -> Result<(), TestError>;
}

struct MemoryRows {
    registry: MemoryDeviceRegistry,
    claims: MemoryDeliveryClaimStore,
    receipts: MemoryPendingReceiptStore,
}

impl OwnerRows for MemoryRows {
    async fn has_claim(&self, claim: &DeliveryClaim) -> Result<bool, TestError> {
        Ok(self.claims.is_claimed(claim))
    }

    async fn has_ticket(&self, owner_id: Uuid) -> Result<bool, TestError> {
        let pending = self.receipts.pending();
        Ok(pending.iter().any(|receipt| receipt.owner_id == owner_id))
    }

    async fn erase(&self, owner_id: Uuid) -> Result<(), TestError> {
        self.registry.erase_owner(owner_id).await?;
        self.claims.erase_owner(owner_id);
        self.receipts.erase_owner(owner_id).await?;
        Ok(())
    }
}

struct PostgresRows(PgPool);

impl OwnerRows for PostgresRows {
    async fn has_claim(&self, claim: &DeliveryClaim) -> Result<bool, TestError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM push_delivery_claims WHERE owner_id = $1 AND kind = $2)",
        )
        .bind(claim.owner_id)
        .bind(claim.kind.as_str())
        .fetch_one(&self.0)
        .await?)
    }

    async fn has_ticket(&self, owner_id: Uuid) -> Result<bool, TestError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM push_pending_receipts WHERE owner_id = $1)",
        )
        .bind(owner_id)
        .fetch_one(&self.0)
        .await?)
    }

    async fn erase(&self, owner_id: Uuid) -> Result<(), TestError> {
        let mut transaction = self.0.begin().await?;
        erase_owner_push_devices(&mut *transaction, owner_id).await?;
        erase_owner_delivery_claims(&mut *transaction, owner_id).await?;
        erase_owner_pending_receipts(&mut *transaction, owner_id).await?;
        transaction.commit().await?;
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
enum Worker {
    #[default]
    Idle,
    Claimed(ClaimToken),
    Recording,
    Releasing(ClaimToken),
}

/// Runs one local date and returns how many messages the provider took.
async fn run_day(
    test: &str,
    seed: u64,
    registry: &impl DeviceRegistry,
    GuardedClaims { store, guarded }: GuardedClaims<'_, impl DeliveryClaimStore>,
    receipts: &impl PendingReceiptStore,
    rows: &impl OwnerRows,
) -> Result<u32, TestError> {
    let sink = SelectedTraceSink::from_env(TraceRun::new(test, seed)?);
    let date = Date::new(2026, 9, 27)?;
    let owner_id = Uuid::new_v4();
    let claim = DeliveryClaim::new(owner_id, date, DeliveryKind::new("daily_reminder")?);
    let device = register_device(registry, owner_id).await?;
    let mut draws = Draws(seed);
    let mut workers = [Worker::Idle; WORKERS.len()];
    let mut accepted = 0_u32;

    let mut erasure_is_due = seed.is_multiple_of(2);

    for step in 0..STEPS {
        let send_ended = workers
            .iter()
            .any(|worker| matches!(worker, Worker::Recording));
        if erasure_is_due && (send_ended || step == LAST_STEP_BEFORE_ERASURE) {
            erasure_is_due = false;
            rows.erase(owner_id).await?;
            trace_event!(sink, model: MODEL, node: "erasure", event: "Erase", args: {},
                state: { held: rows.has_claim(&claim).await?,
                    ticket: rows.has_ticket(owner_id).await? });
        }
        let slot = draws.below(WORKERS.len());
        let name = WORKERS[slot];
        let crashes = draws.below(8) == 0;
        workers[slot] = match workers[slot] {
            Worker::Claimed(_) | Worker::Recording | Worker::Releasing(_) if crashes => {
                trace_event!(sink, model: MODEL, node: name, event: "Crash",
                    args: { worker: name }, state: {});
                Worker::Idle
            }
            Worker::Idle => {
                let token = store.claim(claim.clone(), Timestamp::UNIX_EPOCH).await?;
                trace_event!(sink, model: MODEL, node: name, event: "Claim",
                    args: { worker: name, guarded: guarded },
                    state: { won: token.is_some(), held: rows.has_claim(&claim).await? });
                token.map_or(Worker::Idle, Worker::Claimed)
            }
            Worker::Claimed(_) if draws.below(5) == 0 => {
                accepted += 1;
                trace_event!(sink, model: MODEL, node: name, event: "SendAccepted",
                    args: { worker: name }, state: { accepted: accepted });
                Worker::Recording
            }
            Worker::Recording => {
                let receipt = accepted_receipt(owner_id, name, &device)?;
                receipts
                    .record(vec![receipt], Timestamp::UNIX_EPOCH)
                    .await?;
                trace_event!(sink, model: MODEL, node: name, event: "Record",
                    args: { worker: name }, state: { ticket: rows.has_ticket(owner_id).await? });
                Worker::Idle
            }
            Worker::Claimed(token) => {
                trace_event!(sink, model: MODEL, node: name, event: "SendRefused",
                    args: { worker: name }, state: { accepted: accepted });
                Worker::Releasing(token)
            }
            Worker::Releasing(token) => {
                let answered = draws.below(2) == 0;
                store.release(claim.clone(), token).await?;
                trace_event!(sink, model: MODEL, node: name, event: "Release",
                    args: { worker: name, answered: answered },
                    state: { held: rows.has_claim(&claim).await? });
                if answered {
                    Worker::Idle
                } else {
                    Worker::Releasing(token)
                }
            }
        };
    }

    trace_event!(sink, model: MODEL, node: "clock", event: "EndDay", args: {}, state: {});
    store.purge(date.tomorrow()?, PURGE_LIMIT).await?;
    trace_event!(sink, model: MODEL, node: "maintenance", event: "Purge",
        args: {}, state: { held: rows.has_claim(&claim).await? });
    sink.finish().await?;
    let allowed = if guarded { 1 } else { 2 };
    assert!(accepted <= allowed, "seed {seed} sent {accepted} messages");
    Ok(accepted)
}

async fn register_device(
    registry: &impl DeviceRegistry,
    owner_id: Uuid,
) -> Result<DeviceToken, TestError> {
    let device = DeviceToken::new(format!("{owner_id}-phone"))?;
    registry
        .register(DeviceRegistration::new(
            owner_id,
            device.clone(),
            DevicePlatform::Ios,
            Timestamp::UNIX_EPOCH,
        ))
        .await?;
    Ok(device)
}

fn accepted_receipt(
    owner_id: Uuid,
    worker: &str,
    device: &DeviceToken,
) -> Result<PendingReceipt, TestError> {
    Ok(PendingReceipt {
        ticket: PushTicketId::new(format!("{owner_id}-{worker}"))?,
        owner_id,
        token: device.clone(),
        sent_at: Timestamp::UNIX_EPOCH,
    })
}

/// SplitMix64, so a seed names the same schedule on every run.
struct Draws(u64);

impl Draws {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^= mixed >> 31;
        usize::try_from(mixed % u64::try_from(bound).expect("small bound")).expect("below bound")
    }
}
