//! The response checks against a scripted hub ledger.

use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap;

const WALLET: &str = "hebkit";

#[derive(Clone, Debug)]
enum Op {
    Reserve { key: u8, amount: u64 },
    Settle { key: u8, actual: u64 },
    Release { key: u8 },
    Expire { key: u8 },
}

#[derive(Clone, Copy, Debug)]
enum Tamper {
    None,
    Status(ReservationStatus),
    Charge(u64),
    Amount(u64),
}

/// An honest hub ledger keyed by idempotency key.
#[derive(Default)]
struct Ledger {
    reservations: BTreeMap<u8, CreditReservation>,
}
impl Ledger {
    fn reserve(&mut self, key: u8, amount: u64) -> CreditReservation {
        self.reservations
            .entry(key)
            .or_insert_with(|| CreditReservation {
                id: Uuid::from_u128(u128::from(key)),
                wallet: WALLET.into(),
                amount,
                charged: None,
                status: ReservationStatus::Pending,
                expires_at: 0,
            })
            .clone()
    }
    fn finish(&mut self, key: u8, status: ReservationStatus, charged: Option<u64>) {
        if let Some(r) = self.reservations.get_mut(&key)
            && r.status == ReservationStatus::Pending
        {
            r.status = status;
            r.charged = charged;
        }
    }
}

fn apply(tamper: Tamper, mut r: CreditReservation) -> CreditReservation {
    match tamper {
        Tamper::None => {}
        Tamper::Status(status) => r.status = status,
        Tamper::Charge(charged) => r.charged = Some(charged),
        Tamper::Amount(amount) => r.amount = amount,
    }
    r
}

fn op() -> impl Strategy<Value = Op> {
    let key = 0..4_u8;
    prop_oneof![
        (key.clone(), 1..20_u64).prop_map(|(key, amount)| Op::Reserve { key, amount }),
        (key.clone(), 0..30_u64).prop_map(|(key, actual)| Op::Settle { key, actual }),
        key.clone().prop_map(|key| Op::Release { key }),
        key.prop_map(|key| Op::Expire { key }),
    ]
}

fn status() -> impl Strategy<Value = ReservationStatus> {
    prop_oneof![
        Just(ReservationStatus::Pending),
        Just(ReservationStatus::Settled),
        Just(ReservationStatus::Released),
        Just(ReservationStatus::Expired),
    ]
}

fn tamper() -> impl Strategy<Value = Tamper> {
    prop_oneof![
        4 => Just(Tamper::None),
        1 => status().prop_map(Tamper::Status),
        1 => (0..40_u64).prop_map(Tamper::Charge),
        1 => (1..40_u64).prop_map(Tamper::Amount),
    ]
}

fn overcharged_settlement() -> impl Strategy<Value = Vec<(Op, Tamper)>> {
    (0..4_u8, 2..20_u64)
        .prop_flat_map(|(key, amount)| (Just(key), Just(amount), 0..amount))
        .prop_flat_map(|(key, amount, actual)| {
            (actual + 1..=amount).prop_map(move |charge| {
                vec![
                    (Op::Reserve { key, amount }, Tamper::None),
                    (Op::Settle { key, actual }, Tamper::Charge(charge)),
                ]
            })
        })
}

fn steps() -> impl Strategy<Value = Vec<(Op, Tamper)>> {
    let random = || prop::collection::vec((op(), tamper()), 1..60);
    prop_oneof![
        2 => random(),
        1 => (overcharged_settlement(), random()).prop_map(|(mut first, rest)| {
            first.extend(rest);
            first
        }),
    ]
}

proptest! {
    /// P-16: each accepted reservation is finished at most once, accepted charges
    /// never exceed accepted reservations, and a replay after settle is refused.
    /// Guards: baukit_suite::platform::credits::checked_settlement
    /// Mutant: crates/baukit-suite/src/platform/credits.rs: `charged <= reservation.amount && charged <= actual_amount` -> `charged <= reservation.amount`
    #[test]
    fn accepted_answers_follow_the_reservation_state_machine(
        steps in steps()
    ) {
        let mut ledger = Ledger::default();
        let mut reserved: BTreeMap<u8, u64> = BTreeMap::new();
        let mut finished: BTreeMap<u8, ReservationStatus> = BTreeMap::new();
        let mut charged_total = 0_u64;
        for (op, tamper) in steps {
            match op {
                Op::Reserve { key, amount } => {
                    let first = ledger.reserve(key, amount);
                    let answer = checked_reservation(apply(tamper, first.clone()), amount);
                    if let Ok(r) = &answer {
                        prop_assert_eq!(r.status, ReservationStatus::Pending);
                        prop_assert_eq!(r.amount, amount);
                        // A stateless client cannot catch a hub that relabels a finished
                        // reservation, so only honest answers must respect `finished`.
                        if matches!(tamper, Tamper::None) {
                            prop_assert!(!finished.contains_key(&key));
                        }
                        reserved.entry(key).or_insert(amount);
                    }
                    if matches!(tamper, Tamper::None) {
                        let expected = match first.status {
                            _ if first.amount != amount => Err(invalid_response()),
                            ReservationStatus::Pending => Ok(first),
                            ReservationStatus::Expired => Err(CreditsError::ReservationExpired),
                            ReservationStatus::Released => Err(CreditsError::AlreadyReleased),
                            ReservationStatus::Settled => Err(CreditsError::AlreadySettled {
                                charged: first.charged.unwrap_or_default(),
                            }),
                        };
                        prop_assert_eq!(answer, expected);
                    }
                }
                Op::Settle { key, actual } => {
                    let Some(r) = ledger.reservations.get(&key).cloned() else { continue };
                    if r.status != ReservationStatus::Pending {
                        continue;
                    }
                    let charge = actual.min(r.amount);
                    ledger.finish(key, ReservationStatus::Settled, Some(charge));
                    let honest = ledger.reservations[&key].clone();
                    if let Ok(settled) = checked_settlement(apply(tamper, honest), actual) {
                        let charged = settled.charged.unwrap_or_default();
                        prop_assert!(charged <= settled.amount && charged <= actual);
                        if reserved.contains_key(&key) && !finished.contains_key(&key) {
                            prop_assert!(charged <= reserved[&key] || settled.amount != reserved[&key]);
                            charged_total += charged.min(reserved[&key]);
                            finished.insert(key, ReservationStatus::Settled);
                        }
                    }
                }
                Op::Release { key } => {
                    if ledger.reservations.get(&key).is_none_or(|r| r.status != ReservationStatus::Pending) {
                        continue;
                    }
                    ledger.finish(key, ReservationStatus::Released, None);
                    let honest = ledger.reservations[&key].clone();
                    if let Ok(released) = checked_release(apply(tamper, honest)) {
                        prop_assert!(matches!(
                            released.status,
                            ReservationStatus::Released | ReservationStatus::Expired
                        ));
                        prop_assert!(released.charged.unwrap_or_default() == 0);
                        finished.entry(key).or_insert(ReservationStatus::Released);
                    }
                }
                Op::Expire { key } => ledger.finish(key, ReservationStatus::Expired, None),
            }
        }
        prop_assert!(charged_total <= reserved.values().sum::<u64>());
    }
}

#[test]
fn a_replayed_key_after_settle_is_refused() {
    let mut ledger = Ledger::default();
    let first = ledger.reserve(1, 4);
    assert_eq!(
        checked_reservation(first, 4).map(|r| r.status),
        Ok(ReservationStatus::Pending)
    );
    ledger.finish(1, ReservationStatus::Settled, Some(3));
    assert_eq!(
        checked_reservation(ledger.reserve(1, 4), 4),
        Err(CreditsError::AlreadySettled { charged: 3 })
    );
    assert_eq!(
        checked_reservation(ledger.reserve(1, 5), 5),
        Err(invalid_response()),
        "another amount is not this request's reservation"
    );
}

#[test]
fn a_replayed_key_after_release_says_that_nothing_was_charged() {
    for charged in [None, Some(0)] {
        let mut ledger = Ledger::default();
        ledger.reserve(1, 4);
        ledger.finish(1, ReservationStatus::Released, charged);
        assert_eq!(
            checked_reservation(ledger.reserve(1, 4), 4),
            Err(CreditsError::AlreadyReleased)
        );
    }
}

#[test]
fn a_replayed_key_with_an_impossible_charge_is_rejected() {
    for (status, charged) in [
        (ReservationStatus::Settled, None),
        (ReservationStatus::Settled, Some(5)),
        (ReservationStatus::Released, Some(1)),
    ] {
        let mut ledger = Ledger::default();
        ledger.reserve(1, 4);
        ledger.finish(1, status, charged);
        assert_eq!(
            checked_reservation(ledger.reserve(1, 4), 4),
            Err(invalid_response())
        );
    }
}

#[test]
fn a_cooldown_keeps_its_delay() {
    let retry_after = std::time::Duration::from_secs(17);
    assert_eq!(
        CreditsError::from(HubError::CoolingDown { retry_after }),
        CreditsError::CoolingDown { retry_after }
    );
}

#[test]
fn pending_reservation_with_a_charge_is_rejected() {
    let mut pending = Ledger::default().reserve(1, 4);
    pending.charged = Some(0);
    assert_eq!(
        checked_reservation(pending.clone(), 4),
        Err(invalid_response())
    );
    pending.charged = Some(2);
    assert_eq!(checked_reservation(pending, 4), Err(invalid_response()));
}

#[test]
fn settle_and_release_answers_are_checked() {
    let pending = Ledger::default().reserve(1, 4);
    let settled = |status, charged| CreditReservation {
        status,
        charged,
        ..pending.clone()
    };
    assert!(checked_settlement(settled(ReservationStatus::Settled, Some(4)), 9).is_ok());
    assert!(checked_settlement(settled(ReservationStatus::Settled, Some(5)), 9).is_err());
    assert!(checked_settlement(settled(ReservationStatus::Settled, Some(3)), 2).is_err());
    assert!(checked_settlement(settled(ReservationStatus::Settled, None), 2).is_err());
    assert!(checked_settlement(settled(ReservationStatus::Pending, Some(1)), 2).is_err());
    assert!(checked_release(settled(ReservationStatus::Released, None)).is_ok());
    assert!(checked_release(settled(ReservationStatus::Released, Some(0))).is_ok());
    assert!(checked_release(settled(ReservationStatus::Expired, None)).is_ok());
    assert!(checked_release(settled(ReservationStatus::Expired, Some(0))).is_ok());
    assert!(checked_release(settled(ReservationStatus::Released, Some(1))).is_err());
    assert!(checked_release(settled(ReservationStatus::Expired, Some(1))).is_err());
    assert!(checked_release(settled(ReservationStatus::Pending, None)).is_err());
    assert!(checked_release(settled(ReservationStatus::Settled, Some(1))).is_err());
}

async fn start_max_amount_hub(
    reservation_id: Uuid,
) -> (
    HubCredits,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{Json, Router, extract::Path, routing::post};
    use baukit_config::{LiveSecret, Secret};
    use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let reserve_calls = Arc::clone(&calls);
    let settle_calls = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/api/platform/v1/credits/reservations",
            post(move || {
                let reserve_calls = Arc::clone(&reserve_calls);
                async move {
                    reserve_calls.fetch_add(1, Ordering::SeqCst);
                    Json(CreditReservation {
                        id: reservation_id,
                        wallet: WALLET.to_owned(),
                        amount: MAX_CREDIT_AMOUNT,
                        charged: None,
                        status: ReservationStatus::Pending,
                        expires_at: 0,
                    })
                }
            }),
        )
        .route(
            "/api/platform/v1/credits/reservations/{id}/settle",
            post(move |Path(id): Path<Uuid>| {
                let settle_calls = Arc::clone(&settle_calls);
                async move {
                    settle_calls.fetch_add(1, Ordering::SeqCst);
                    Json(CreditReservation {
                        id,
                        wallet: WALLET.to_owned(),
                        amount: MAX_CREDIT_AMOUNT,
                        charged: Some(MAX_CREDIT_AMOUNT),
                        status: ReservationStatus::Settled,
                        expires_at: 0,
                    })
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let config = crate::platform::HubClientConfig {
        api_url: format!("http://{address}/api"),
        token: Some(LiveSecret::fixed(Secret::new("sbsvc_test".to_owned()))),
        ..Default::default()
    };
    let guarded = GuardedClient::new(
        "suite-peer",
        EgressOptions::default()
            .with_policy(AddressPolicy::AllowLoopback)
            .with_error_body_limit(1024)
            .expect("limit"),
    )
    .expect("client");
    let hub = Arc::new(HubClient::new(&config, WALLET, guarded).expect("hub"));
    (HubCredits::new(hub), calls, server)
}

#[tokio::test]
async fn hub_credits_enforces_maximum_credit_amount_bounds() {
    use std::sync::atomic::Ordering;

    let reservation_id = Uuid::from_u128(0x42);
    let (credits, calls, server) = start_max_amount_hub(reservation_id).await;

    assert_eq!(
        credits
            .reserve("suite|alice", MAX_CREDIT_AMOUNT + 1, "over-max")
            .await,
        Err(CreditsError::AmountInvalid)
    );
    assert_eq!(
        credits.settle(reservation_id, MAX_CREDIT_AMOUNT + 1).await,
        Err(CreditsError::AmountInvalid)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let hold = credits
        .reserve("suite|alice", MAX_CREDIT_AMOUNT, "at-max")
        .await
        .expect("max reserve");
    assert!(matches!(
        hold,
        CreditHold::Reserved(CreditReservation {
            amount: MAX_CREDIT_AMOUNT,
            ..
        })
    ));
    let settled = credits
        .settle(reservation_id, MAX_CREDIT_AMOUNT)
        .await
        .expect("max settle");
    assert_eq!(settled.charged, Some(MAX_CREDIT_AMOUNT));
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    server.abort();
}
