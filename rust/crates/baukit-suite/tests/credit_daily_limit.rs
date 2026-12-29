use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    sync::{Mutex, PoisonError},
};

use baukit_auth::credential_usage::{CredentialLimits, Spend};
use baukit_suite::platform::{
    CreditBalance, CreditHold, CreditReservation, Credits, CreditsError, ReservationStatus,
};
use baukit_test::{InMemoryCredentialUsage, SpendRefusal};
use jiff::Timestamp;
use uuid::Uuid;

const OWNER: Uuid = Uuid::from_u128(1);
const TOKEN: Uuid = Uuid::from_u128(2);
const NOON: Timestamp = Timestamp::constant(1_800_014_400, 0);
const COST: u32 = 3;
const DAILY_LIMIT: u32 = 5;

/// A wallet of the hub that keeps one reservation per idempotency key.
struct Wallet {
    available: u64,
    reservations: Mutex<BTreeMap<String, CreditReservation>>,
}

impl Wallet {
    fn new(available: u64) -> Self {
        Self {
            available,
            reservations: Mutex::default(),
        }
    }

    fn keys(&self) -> Vec<String> {
        let reservations = self.reservations.lock();
        let reservations = reservations.unwrap_or_else(PoisonError::into_inner);
        reservations.keys().cloned().collect()
    }
}

impl Credits for Wallet {
    async fn reserve(
        &self,
        _suite_subject: &str,
        amount: u64,
        idempotency_key: &str,
    ) -> Result<CreditHold, CreditsError> {
        let reservations = self.reservations.lock();
        let mut reservations = reservations.unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = reservations.get(idempotency_key) {
            return Ok(CreditHold::Reserved(first.clone()));
        }
        let held: u64 = reservations.values().map(|held| held.amount).sum();
        if held + amount > self.available {
            return Err(CreditsError::Insufficient);
        }
        let reservation = CreditReservation {
            id: Uuid::new_v4(),
            wallet: "example".to_owned(),
            amount,
            charged: None,
            status: ReservationStatus::Pending,
            expires_at: NOON.as_second() + 60,
        };
        reservations.insert(idempotency_key.to_owned(), reservation.clone());
        Ok(CreditHold::Reserved(reservation))
    }

    async fn settle(&self, _: Uuid, _: u64) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::ReservationNotFound)
    }

    async fn release(&self, _: Uuid) -> Result<CreditReservation, CreditsError> {
        Err(CreditsError::ReservationNotFound)
    }

    async fn balance(&self, _: &str) -> Result<CreditBalance, CreditsError> {
        Err(CreditsError::WalletUnknown)
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Refused {
    DailyLimit,
    Wallet(CreditsError),
}

/// Step 1: one transaction counts the credits for the operation.
fn count(usage: &mut InMemoryCredentialUsage, operation_id: Uuid) -> Result<(), Refused> {
    let spend = Spend {
        operation_id,
        units: COST,
    };
    let limits = CredentialLimits {
        write_limit_per_day: None,
        spend_limit_per_day: NonZeroU32::new(DAILY_LIMIT),
    };
    match usage.reserve_spend(OWNER, TOKEN, spend, limits, NOON) {
        Ok(_) => Ok(()),
        Err(SpendRefusal::LimitReached(_)) => Err(Refused::DailyLimit),
        Err(SpendRefusal::OperationReused) => panic!("each operation has its own ID"),
    }
}

/// Steps 2 and 3: the hub reserves with the same ID, and a refusal gives the credits back.
async fn reserve(
    usage: &mut InMemoryCredentialUsage,
    wallet: &impl Credits,
    operation_id: Uuid,
) -> Result<CreditHold, Refused> {
    let key = operation_id.to_string();
    let reserved = wallet.reserve("suite|alice", u64::from(COST), &key).await;
    reserved.map_err(|error| {
        usage.return_spend(OWNER, operation_id);
        Refused::Wallet(error)
    })
}

#[tokio::test]
async fn a_spend_above_the_daily_limit_never_reaches_the_hub() {
    let (mut usage, wallet) = (InMemoryCredentialUsage::new(), Wallet::new(100));
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    count(&mut usage, first).expect("room for one");
    let hold = reserve(&mut usage, &wallet, first).await;
    assert!(matches!(hold, Ok(CreditHold::Reserved(_))));

    assert_eq!(count(&mut usage, second), Err(Refused::DailyLimit));
    assert_eq!(wallet.keys(), [first.to_string()]);
    assert_eq!(usage.spent(OWNER, TOKEN, NOON), u64::from(COST));
}

#[tokio::test]
async fn a_refusal_of_the_hub_gives_the_credits_back_once() {
    let (mut usage, wallet) = (InMemoryCredentialUsage::new(), Wallet::new(0));
    let refused = Uuid::new_v4();
    count(&mut usage, refused).expect("room for one");
    assert_eq!(
        reserve(&mut usage, &wallet, refused).await,
        Err(Refused::Wallet(CreditsError::Insufficient))
    );
    assert_eq!(usage.spent(OWNER, TOKEN, NOON), 0);

    count(&mut usage, Uuid::new_v4()).expect("the room is free again");
    assert!(!usage.return_spend(OWNER, refused));
    assert_eq!(usage.spent(OWNER, TOKEN, NOON), u64::from(COST));
}

#[tokio::test]
async fn a_retry_after_a_crash_counts_and_reserves_once() {
    let (mut usage, wallet) = (InMemoryCredentialUsage::new(), Wallet::new(100));
    let operation = Uuid::new_v4();
    count(&mut usage, operation).expect("room for one");
    assert_eq!(usage.spent(OWNER, TOKEN, NOON), u64::from(COST));

    let mut holds = Vec::new();
    for _ in 0..2 {
        count(&mut usage, operation).expect("a repeat counts nothing");
        holds.push(reserve(&mut usage, &wallet, operation).await);
    }
    assert!(holds[0].is_ok());
    assert_eq!(holds[0], holds[1]);
    assert_eq!(usage.spent(OWNER, TOKEN, NOON), u64::from(COST));
}
