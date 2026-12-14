//! The race check against an in-memory store with the bugs it has to find.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use super::*;

const KEY: &str = "request-1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Answer {
    Created(usize),
    AlreadyClaimed,
}

#[derive(Default)]
struct Rows {
    replays: BTreeMap<&'static str, Answer>,
    claims: Vec<&'static str>,
}

#[derive(Clone, Copy)]
enum Write {
    /// The transaction looks at the key again before anything else.
    ChecksKeyFirst,
    /// The transaction trusts the lookup before it.
    TrustsLookup,
    /// The transaction finds the reward claimed before it looks at the key.
    ChecksClaimFirst,
}

struct Product {
    rows: Mutex<Rows>,
    key_lock: tokio::sync::Mutex<()>,
    gate: SameKeyGate,
    write: Write,
}

impl Product {
    fn new(write: Write) -> Arc<Self> {
        Arc::new(Self {
            rows: Mutex::default(),
            key_lock: tokio::sync::Mutex::default(),
            gate: SameKeyGate::new(),
            write,
        })
    }

    async fn claim(&self) -> Answer {
        let stored = self.rows.lock().expect("rows").replays.get(KEY).copied();
        if let Some(answer) = stored {
            return answer;
        }
        self.gate.lookup_done().await;
        self.commit()
    }

    fn commit(&self) -> Answer {
        let mut rows = self.rows.lock().expect("rows");
        match self.write {
            Write::ChecksKeyFirst => {
                if let Some(answer) = rows.replays.get(KEY) {
                    return *answer;
                }
            }
            Write::TrustsLookup => {}
            Write::ChecksClaimFirst if !rows.claims.is_empty() => return Answer::AlreadyClaimed,
            Write::ChecksClaimFirst => {}
        }
        rows.claims.push(KEY);
        let answer = Answer::Created(rows.claims.len());
        rows.replays.insert(KEY, answer);
        answer
    }

    fn claims(&self) -> impl Future<Output = u64> {
        let claims = self.rows.lock().expect("rows").claims.len();
        std::future::ready(u64::try_from(claims).expect("few claims"))
    }
}

async fn check(product: &Product) -> Result<(), SameKeyRaceError> {
    check_same_key_race(&product.gate, || product.claim(), || product.claims()).await
}

#[tokio::test]
async fn a_write_that_checks_the_key_again_passes() {
    let product = Product::new(Write::ChecksKeyFirst);
    assert_same_key_race(&product.gate, || product.claim(), || product.claims()).await;
}

#[tokio::test]
async fn a_key_checked_only_before_the_write_writes_twice() {
    let product = Product::new(Write::TrustsLookup);
    assert_eq!(check(&product).await, Err(SameKeyRaceError::Effects(2)));
}

#[tokio::test]
async fn a_business_check_before_the_key_changes_the_answer() {
    let product = Product::new(Write::ChecksClaimFirst);
    assert_eq!(
        check(&product).await,
        Err(SameKeyRaceError::DifferentAnswers)
    );
}

#[tokio::test(start_paused = true)]
async fn a_lock_on_the_key_before_the_lookup_passes() {
    let product = Product::new(Write::TrustsLookup);
    let locked = || async {
        let _lock = product.key_lock.lock().await;
        product.claim().await
    };
    let result = check_same_key_race(&product.gate, locked, || product.claims()).await;
    assert_eq!(result, Ok(()));
}

#[tokio::test]
async fn a_request_that_skips_the_gate_is_reported() {
    let product = Product::new(Write::ChecksKeyFirst);
    product.claim().await;
    assert_eq!(check(&product).await, Err(SameKeyRaceError::GateNotReached));
}

#[tokio::test(start_paused = true)]
async fn a_request_that_never_ends_is_reported() {
    let product = Product::new(Write::ChecksKeyFirst);
    let stuck = || std::future::pending::<Answer>();
    let result = check_same_key_race(&product.gate, stuck, || product.claims()).await;
    assert_eq!(result, Err(SameKeyRaceError::TimedOut));
}
