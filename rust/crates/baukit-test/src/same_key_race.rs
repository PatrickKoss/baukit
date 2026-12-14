use std::{
    fmt,
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::{sync::Notify, time::timeout};

const DEADLINE: Duration = Duration::from_secs(30);
const SECOND_REQUEST_HEAD_START: Duration = Duration::from_secs(2);

/// Holds one request between its replay lookup and its write.
///
/// Clones share the gate. Wrap the product's replay port in the test and call [`Self::lookup_done`]
/// when the lookup found no stored result. Outside [`check_same_key_race`] the call returns at once.
#[derive(Clone, Debug, Default)]
pub struct SameKeyGate {
    inner: Arc<GateState>,
}

#[derive(Debug, Default)]
struct GateState {
    armed: AtomicBool,
    reached: Notify,
    opened: Notify,
}

impl SameKeyGate {
    /// Creates a gate that holds nothing until a check uses it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reports that a replay lookup found nothing. The first call of a check waits here until the
    /// second request had its turn. Every other call returns at once.
    pub async fn lookup_done(&self) {
        if self.inner.armed.swap(false, Ordering::SeqCst) {
            self.inner.reached.notify_one();
            self.inner.opened.notified().await;
        }
    }
}

/// What [`check_same_key_race`] found. No message contains an answer of the product.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SameKeyRaceError {
    /// The first request ended without a call of [`SameKeyGate::lookup_done`].
    GateNotReached,
    /// The requests did not finish in time.
    TimedOut,
    /// The two requests wrote this many effects instead of one.
    Effects(u64),
    /// Both requests wrote one effect in total, and their answers differ.
    DifferentAnswers,
}

impl fmt::Display for SameKeyRaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GateNotReached => formatter
                .write_str("the first request never called SameKeyGate::lookup_done after its replay lookup"),
            Self::TimedOut => write!(
                formatter,
                "two requests with one key did not finish within {DEADLINE:?}"
            ),
            Self::Effects(found) => write!(
                formatter,
                "two requests with one key wrote {found} effects instead of one: the write does not check the key again"
            ),
            Self::DifferentAnswers => formatter.write_str(
                "two requests with one key got different answers: the request that lost the race must replay the stored result",
            ),
        }
    }
}

impl std::error::Error for SameKeyRaceError {}

/// Sends the same keyed request twice and lets the second one commit between the first one's replay
/// lookup and its write.
///
/// `request` sends the request with a fixed idempotency key, and `effects` counts the committed
/// effects it has. A product that looks the key up before the write and does not check it again in
/// the transaction writes two effects, or answers the first request with a business conflict that the
/// second request caused.
///
/// When the product locks the key before the lookup, the second request waits for the first one. The
/// check then opens the gate after two seconds and expects the same result.
///
/// # Errors
///
/// The first [`SameKeyRaceError`] found, a wrong number of effects before different answers.
pub async fn check_same_key_race<Answer, Request, Count>(
    gate: &SameKeyGate,
    request: impl Fn() -> Request,
    effects: impl Fn() -> Count,
) -> Result<(), SameKeyRaceError>
where
    Answer: PartialEq,
    Request: Future<Output = Answer>,
    Count: Future<Output = u64>,
{
    let before = effects().await;
    let answers = timeout(DEADLINE, race(gate, request)).await;
    gate.inner.armed.store(false, Ordering::SeqCst);
    let (first, second) = answers.map_err(|_| SameKeyRaceError::TimedOut)??;
    let written = effects().await.saturating_sub(before);
    if written != 1 {
        return Err(SameKeyRaceError::Effects(written));
    }
    if first != second {
        return Err(SameKeyRaceError::DifferentAnswers);
    }
    Ok(())
}

/// Panics when [`check_same_key_race`] finds an error.
///
/// # Panics
///
/// Panics with the message of the [`SameKeyRaceError`].
pub async fn assert_same_key_race<Answer, Request, Count>(
    gate: &SameKeyGate,
    request: impl Fn() -> Request,
    effects: impl Fn() -> Count,
) where
    Answer: PartialEq,
    Request: Future<Output = Answer>,
    Count: Future<Output = u64>,
{
    if let Err(error) = check_same_key_race(gate, request, effects).await {
        panic!("{error}");
    }
}

async fn race<Answer, Request>(
    gate: &SameKeyGate,
    request: impl Fn() -> Request,
) -> Result<(Answer, Answer), SameKeyRaceError>
where
    Request: Future<Output = Answer>,
{
    gate.inner.armed.store(true, Ordering::SeqCst);
    let mut first = pin!(request());
    tokio::select! {
        biased;
        () = gate.inner.reached.notified() => {}
        _ = &mut first => return Err(SameKeyRaceError::GateNotReached),
    }
    let mut second = pin!(request());
    let early = timeout(SECOND_REQUEST_HEAD_START, &mut second).await;
    gate.inner.opened.notify_one();
    match early {
        Ok(second) => Ok((first.await, second)),
        Err(_) => Ok(tokio::join!(first, second)),
    }
}

#[cfg(test)]
#[path = "same_key_race_tests.rs"]
mod tests;
