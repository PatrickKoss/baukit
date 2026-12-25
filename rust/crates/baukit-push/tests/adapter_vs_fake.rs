#![cfg(test)]
//! Holds the in-memory push stores equal to the PostgreSQL adapters on generated command
//! streams across the device registry, delivery claims and pending receipts.

use std::{error::Error, num::NonZeroU32, path::PathBuf};

use baukit_push::{
    ClaimToken, DeliveryClaim, DeliveryClaimStore, DeliveryKind, DeviceInstallSecret,
    DevicePlatform, DeviceRegistration, DeviceRegistry, DeviceToken, MemoryDeliveryClaimStore,
    MemoryDeviceRegistry, MemoryPendingReceiptStore, PendingReceipt, PendingReceiptStore,
    PostgresDeliveryClaimStore, PostgresDeviceRegistry, PostgresPendingReceiptStore,
    PushStoreError, PushTicketId, RegisteredDevice,
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp, civil::Date};
use sqlx::PgPool;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const OWNERS: usize = 2;
const TOKENS: [&str; 4] = ["token-0", "token-1", "token-2", "token-3"];
const SECRETS: [&str; 2] = [
    "install-secret-0000000000000000",
    "install-secret-1111111111111111",
];
const TICKETS: usize = 4;
const CAP: NonZeroU32 = NonZeroU32::MIN.saturating_add(1);
const START_SECOND: i64 = 1_800_000_000;

#[derive(Clone, Copy, Debug)]
enum Command {
    Advance(i64),
    Register {
        owner: usize,
        token: usize,
        android: bool,
        secret: Option<usize>,
    },
    Rotate {
        owner: usize,
        previous: usize,
        token: usize,
    },
    Unregister {
        owner: usize,
        token: usize,
    },
    List(usize),
    Invalidate {
        token: usize,
        sent_ago: i64,
    },
    EraseDevices(usize),
    Claim {
        owner: usize,
        day: i8,
    },
    ReleaseClaim(usize),
    PurgeClaims {
        before_day: i8,
        limit: u32,
    },
    Record {
        ticket: usize,
        owner: usize,
        token: usize,
        due_in: i64,
    },
    TakeDue {
        retry_in: i64,
        limit: u32,
    },
    DeleteTicket(usize),
    PurgeReceipts {
        sent_ago: i64,
        limit: u32,
    },
    EraseReceipts(usize),
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let owner = rng.index(OWNERS);
    let token = rng.index(TOKENS.len());
    let seconds =
        |rng: &mut DifferentialRng, bound: u64| i64::try_from(rng.below(bound)).unwrap_or(0);
    let limit = |rng: &mut DifferentialRng| u32::try_from(rng.below(3)).unwrap_or(0) + 1;
    match rng.below(15) {
        0 => Command::Advance(seconds(rng, 20)),
        1 | 2 => Command::Register {
            owner,
            token,
            android: rng.chance(1, 2),
            secret: rng.chance(1, 2).then(|| rng.index(SECRETS.len())),
        },
        3 => Command::Rotate {
            owner,
            previous: rng.index(TOKENS.len()),
            token,
        },
        4 => Command::Unregister { owner, token },
        5 => Command::List(owner),
        6 => Command::Invalidate {
            token,
            sent_ago: seconds(rng, 20),
        },
        7 => Command::EraseDevices(owner),
        8 => Command::Claim {
            owner,
            day: i8::try_from(rng.below(3)).unwrap_or(0) + 1,
        },
        9 => Command::ReleaseClaim(rng.index(8)),
        10 => Command::PurgeClaims {
            before_day: i8::try_from(rng.below(4)).unwrap_or(0) + 1,
            limit: limit(rng),
        },
        11 => Command::Record {
            ticket: rng.index(TICKETS),
            owner,
            token,
            due_in: seconds(rng, 10) - 3,
        },
        12 => Command::TakeDue {
            retry_in: seconds(rng, 10),
            limit: limit(rng),
        },
        13 => match rng.below(3) {
            0 => Command::DeleteTicket(rng.index(TICKETS)),
            1 => Command::PurgeReceipts {
                sent_ago: seconds(rng, 20),
                limit: limit(rng),
            },
            _ => Command::EraseReceipts(owner),
        },
        _ => Command::List(owner),
    }
}

/// The three stores of one adapter family.
struct Stores<R, C, P> {
    registry: R,
    claims: C,
    receipts: P,
}

struct Driver<R, C, P> {
    stores: Stores<R, C, P>,
    now: Timestamp,
    claims: Vec<(DeliveryClaim, ClaimToken)>,
}

#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Nothing,
    Count(u64),
    Flag(bool),
    Evicted(u64),
    Devices(Vec<DeviceView>),
    Claimed(bool),
    Taken(Vec<(String, Uuid, String, Timestamp)>),
    Refused,
    Internal,
}

#[derive(Debug, PartialEq, Eq)]
struct DeviceView {
    owner_id: Uuid,
    token_index: Option<usize>,
    platform: DevicePlatform,
    created_at: Timestamp,
    last_registered_at: Timestamp,
}

impl DeviceView {
    fn of(device: &RegisteredDevice) -> Self {
        Self {
            owner_id: device.owner_id,
            token_index: TOKENS
                .iter()
                .position(|token| *token == device.token.expose()),
            platform: device.platform,
            created_at: device.created_at,
            last_registered_at: device.last_registered_at,
        }
    }
}

fn observed<T>(result: Result<T, PushStoreError>, map: impl FnOnce(T) -> Observed) -> Observed {
    match result {
        Ok(value) => map(value),
        Err(PushStoreError::TokenHeldByAnotherOwner) => Observed::Refused,
        Err(PushStoreError::Internal(_)) => Observed::Internal,
    }
}

fn owner(index: usize) -> Uuid {
    Uuid::from_u128(u128::try_from(index).unwrap_or(0) + 1)
}

fn token(index: usize) -> DeviceToken {
    DeviceToken::new(TOKENS[index]).unwrap_or_else(|error| panic!("valid test token: {error}"))
}

fn ticket(index: usize) -> PushTicketId {
    PushTicketId::new(format!("ticket-{index}"))
        .unwrap_or_else(|error| panic!("valid ticket: {error}"))
}

fn day(day: i8) -> Date {
    Date::new(2027, 1, day).unwrap_or_else(|error| panic!("valid test date: {error}"))
}

impl<R, C, P> Driver<R, C, P> {
    fn new(stores: Stores<R, C, P>) -> Self {
        Self {
            stores,
            now: Timestamp::from_second(START_SECOND).unwrap_or(Timestamp::UNIX_EPOCH),
            claims: Vec::new(),
        }
    }

    fn at(&self, seconds: i64) -> Timestamp {
        self.now
            .saturating_add(SignedDuration::from_secs(seconds))
            .unwrap_or(self.now)
    }

    fn registration(
        &self,
        owner_index: usize,
        token_index: usize,
        android: bool,
    ) -> DeviceRegistration {
        let platform = if android {
            DevicePlatform::Android
        } else {
            DevicePlatform::Ios
        };
        DeviceRegistration::new(owner(owner_index), token(token_index), platform, self.now)
    }
}

impl<R, C, P> Driver<R, C, P>
where
    R: DeviceRegistry,
    C: DeliveryClaimStore,
    P: PendingReceiptStore,
{
    async fn registry_command(&self, command: Command) -> Observed {
        let registry = &self.stores.registry;
        match command {
            Command::Register {
                owner,
                token,
                android,
                secret,
            } => {
                let mut registration = self.registration(owner, token, android);
                if let Some(secret) = secret {
                    let secret = DeviceInstallSecret::new(SECRETS[secret])
                        .unwrap_or_else(|error| panic!("valid install secret: {error}"));
                    registration = registration.with_install_secret(secret);
                }
                observed(registry.register(registration).await, |outcome| {
                    Observed::Evicted(outcome.evicted)
                })
            }
            Command::Rotate {
                owner,
                previous,
                token: next,
            } => {
                let registration = self.registration(owner, next, false);
                observed(
                    registry.rotate(token(previous), registration).await,
                    |outcome| Observed::Evicted(outcome.evicted),
                )
            }
            Command::Unregister {
                owner: index,
                token: value,
            } => observed(
                registry.unregister(owner(index), token(value)).await,
                Observed::Flag,
            ),
            Command::List(index) => {
                observed(registry.list_for_owner(owner(index)).await, |devices| {
                    Observed::Devices(devices.iter().map(DeviceView::of).collect())
                })
            }
            Command::Invalidate {
                token: value,
                sent_ago,
            } => {
                let sent_at = self.at(-sent_ago);
                observed(
                    registry.invalidate(vec![token(value)], sent_at).await,
                    Observed::Count,
                )
            }
            Command::EraseDevices(index) => {
                observed(registry.erase_owner(owner(index)).await, Observed::Count)
            }
            _ => Observed::Nothing,
        }
    }

    async fn claim_command(&mut self, command: Command) -> Observed {
        match command {
            Command::Claim {
                owner: index,
                day: local,
            } => {
                let kind = DeliveryKind::new("reminder")
                    .unwrap_or_else(|error| panic!("valid kind: {error}"));
                let claim = DeliveryClaim::new(owner(index), day(local), kind);
                let result = self.stores.claims.claim(claim.clone(), self.now).await;
                if let Ok(Some(won)) = &result {
                    self.claims.push((claim, *won));
                }
                observed(result, |won| Observed::Claimed(won.is_some()))
            }
            Command::ReleaseClaim(index) => {
                let Some((claim, won)) = index
                    .checked_rem(self.claims.len())
                    .and_then(|index| self.claims.get(index))
                else {
                    return Observed::Nothing;
                };
                observed(
                    self.stores.claims.release(claim.clone(), *won).await,
                    Observed::Flag,
                )
            }
            Command::PurgeClaims { before_day, limit } => {
                let limit = NonZeroU32::new(limit).unwrap_or(NonZeroU32::MIN);
                observed(
                    self.stores.claims.purge(day(before_day), limit).await,
                    Observed::Count,
                )
            }
            _ => Observed::Nothing,
        }
    }

    async fn receipt_command(&self, command: Command) -> Observed {
        let receipts = &self.stores.receipts;
        match command {
            Command::Record {
                ticket: index,
                owner: owner_index,
                token: value,
                due_in,
            } => {
                let receipt = PendingReceipt {
                    ticket: ticket(index),
                    owner_id: owner(owner_index),
                    token: token(value),
                    sent_at: self.now,
                };
                observed(
                    receipts.record(vec![receipt], self.at(due_in)).await,
                    Observed::Count,
                )
            }
            Command::TakeDue { retry_in, limit } => {
                let limit = NonZeroU32::new(limit).unwrap_or(NonZeroU32::MIN);
                observed(
                    receipts.take_due(self.now, self.at(retry_in), limit).await,
                    |taken| {
                        let mut taken: Vec<_> = taken
                            .iter()
                            .map(|receipt| {
                                (
                                    receipt.ticket.as_str().to_owned(),
                                    receipt.owner_id,
                                    receipt.token.expose().to_owned(),
                                    receipt.sent_at,
                                )
                            })
                            .collect();
                        taken.sort();
                        Observed::Taken(taken)
                    },
                )
            }
            Command::DeleteTicket(index) => {
                observed(receipts.delete(vec![ticket(index)]).await, Observed::Count)
            }
            Command::PurgeReceipts { sent_ago, limit } => {
                let limit = NonZeroU32::new(limit).unwrap_or(NonZeroU32::MIN);
                observed(
                    receipts.purge(self.at(-sent_ago), limit).await,
                    Observed::Count,
                )
            }
            Command::EraseReceipts(index) => {
                observed(receipts.erase_owner(owner(index)).await, Observed::Count)
            }
            _ => Observed::Nothing,
        }
    }
}

impl<R, C, P> DifferentialSubject<Command> for Driver<R, C, P>
where
    R: DeviceRegistry,
    C: DeliveryClaimStore,
    P: PendingReceiptStore,
{
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        match *command {
            Command::Advance(seconds) => {
                self.now = self.at(seconds);
                Observed::Nothing
            }
            Command::Register { .. }
            | Command::Rotate { .. }
            | Command::Unregister { .. }
            | Command::List(_)
            | Command::Invalidate { .. }
            | Command::EraseDevices(_) => self.registry_command(*command).await,
            Command::Claim { .. } | Command::ReleaseClaim(_) | Command::PurgeClaims { .. } => {
                self.claim_command(*command).await
            }
            Command::Record { .. }
            | Command::TakeDue { .. }
            | Command::DeleteTicket(_)
            | Command::PurgeReceipts { .. }
            | Command::EraseReceipts(_) => self.receipt_command(*command).await,
        }
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_stores_match_postgres_on_generated_streams() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    for device_check in [false, true] {
        assert_differential(
            DifferentialConfig::default(),
            || generate,
            async || {
                sqlx::query("TRUNCATE push_devices, push_delivery_claims, push_pending_receipts")
                    .execute(&pool)
                    .await
                    .map_err(|error| error.to_string())?;
                let claims = PostgresDeliveryClaimStore::new(pool.clone());
                Ok::<_, String>(Driver::new(Stores {
                    registry: PostgresDeviceRegistry::new(pool.clone()).with_devices_per_owner(CAP),
                    claims: if device_check {
                        claims.with_device_check()
                    } else {
                        claims
                    },
                    receipts: PostgresPendingReceiptStore::new(pool.clone()),
                }))
            },
            async || {
                let registry = MemoryDeviceRegistry::new().with_devices_per_owner(CAP);
                let claims = MemoryDeliveryClaimStore::new();
                Ok::<_, String>(Driver::new(Stores {
                    claims: if device_check {
                        claims.with_device_check(registry.clone())
                    } else {
                        claims
                    },
                    receipts: MemoryPendingReceiptStore::new().with_registry(registry.clone()),
                    registry,
                }))
            },
        )
        .await;
    }
    Ok(())
}
