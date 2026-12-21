//! The JwksFlight trace test.
//!
//! Three callers look up keys in one [`JwksCache`] while the provider rotates its
//! keys, fails, and answers late, and while callers go away. Each seed writes
//! `JwksFlight/jwks_flight_trace-<seed>.ndjson` under `BAUKIT_TRACE_DIR`, which
//! `models/trace-check.sh` checks against `JwksFlightTrace.tla`.

use baukit_trace::{SelectedTraceSink, TraceMap, TraceRun, TraceSink as _, trace_event};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Lookup = JoinHandle<Result<Jwk, VerificationError>>;

const MODEL: &str = "JwksFlight";
const REQUESTS: [&str; 3] = ["r1", "r2", "r3"];
/// `MaxKid` keys of `JwksFlightTrace.cfg`, then one the provider never publishes.
const KIDS: [&str; 3] = ["k1", "k2", "k3"];
const PUBLISHED_AT_LAST: usize = 2;
/// One model tick. `Fresh` and `Cooldown` are 2 ticks, `Usable` is 4,
/// `Limit` is 3.
const TICK: Duration = Duration::from_secs(15);
const SEEDS: u64 = 12;
const STEPS: usize = 60;

#[tokio::test(start_paused = true)]
async fn jwks_flight_trace_matches_the_provider() -> TestResult {
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("jwks_flight_trace", seed)?);
        Machine::new(seed, &sink).run().await?;
        sink.finish().await?;
    }
    Ok(())
}

struct Machine<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    fixture: Fixture,
    ticks: u32,
    published: usize,
    calls: [Option<Lookup>; REQUESTS.len()],
    fetching: bool,
}

impl<'a> Machine<'a> {
    fn new(seed: u64, sink: &'a SelectedTraceSink) -> Self {
        let source = FakeSource::gated();
        *source.set.lock().expect("set") = key_set(&KIDS[..1]);
        let policy = JwksPolicy {
            ttl: TICK * 2,
            cooldown: TICK * 2,
            stale_grace: TICK * 2,
            wait_limit: TICK * 3,
        };
        Self {
            sink,
            random: Random(seed),
            fixture: Fixture::with_policy(source, policy),
            ticks: 0,
            published: 1,
            calls: [None, None, None],
            fetching: false,
        }
    }

    async fn run(mut self) -> TestResult {
        for _ in 0..STEPS {
            let request = self.random.below(REQUESTS.len());
            match self.random.below(12) {
                0 | 1 => self.tick().await,
                2 => self.rotate().await,
                3 | 4 => self.finish().await?,
                5 | 6 => self.cancel(request).await,
                _ => self.look_up(request).await?,
            }
        }
        self.finish().await
    }

    async fn tick(&mut self) {
        self.ticks += 1;
        self.fixture.set_time(TICK * self.ticks);
        trace_event!(self.sink, model: MODEL, node: "clock", event: "Tick",
            args: {}, state: { now: self.ticks });
    }

    async fn rotate(&mut self) {
        if self.published == PUBLISHED_AT_LAST {
            return;
        }
        self.published += 1;
        *self.fixture.source.set.lock().expect("set") = key_set(&KIDS[..self.published]);
        trace_event!(self.sink, model: MODEL, node: "provider", event: "Rotate",
            args: {}, state: { kid: number(self.published) });
    }

    async fn look_up(&mut self, request: usize) -> TestResult {
        if self.calls[request].is_some() {
            return Ok(());
        }
        let name = REQUESTS[request];
        let kid = self.random.below(KIDS.len());
        let fetches = self.fixture.source.fetches();
        let call = self.fixture.start(KIDS[kid], TICK * self.ticks).await;
        let kid = number(kid + 1);
        if call.is_finished() {
            let answer = answer(&call.await?);
            trace_event!(self.sink, model: MODEL, node: name, event: "Answer",
                args: { kid: kid, request: name }, state: { answer: answer });
            return Ok(());
        }
        self.calls[request] = Some(call);
        if self.fixture.source.fetches() == fetches {
            trace_event!(self.sink, model: MODEL, node: name, event: "Join",
                args: { kid: kid, request: name }, state: {});
        } else {
            self.fetching = true;
            self.take_leader_of_a_replaced_fetch().await?;
            trace_event!(self.sink, model: MODEL, node: name, event: "Lead",
                args: { kid: kid, request: name }, state: {});
        }
        Ok(())
    }

    async fn take_leader_of_a_replaced_fetch(&mut self) -> TestResult {
        let finished = self
            .calls
            .iter_mut()
            .find(|call| call.as_ref().is_some_and(JoinHandle::is_finished));
        if let Some(call) = finished.and_then(Option::take) {
            assert_ne!(answer(&call.await?), "unknown");
        }
        Ok(())
    }

    async fn cancel(&mut self, request: usize) {
        let Some(call) = self.calls[request].take() else {
            return;
        };
        call.abort();
        settle().await;
        let name = REQUESTS[request];
        trace_event!(self.sink, model: MODEL, node: name, event: "Cancel",
            args: { request: name }, state: {});
    }

    async fn finish(&mut self) -> TestResult {
        if !self.fetching {
            return Ok(());
        }
        let ok = self.random.below(3) > 0;
        self.fixture.source.down.store(!ok, Ordering::SeqCst);
        self.fixture.source.gate.add_permits(1);
        settle().await;
        self.fetching = false;
        let mut answers = TraceMap::new();
        for (name, call) in REQUESTS.iter().zip(&mut self.calls) {
            if let Some(call) = call.take() {
                answers.insert(*name, answer(&call.await?));
            }
        }
        trace_event!(self.sink, model: MODEL, node: "provider", event: "Finish",
            args: { kid: number(self.published), ok: ok }, state: { answers: answers });
        Ok(())
    }
}

fn number(value: usize) -> u32 {
    u32::try_from(value).expect("a key number fits")
}

fn answer(result: &Result<Jwk, VerificationError>) -> &'static str {
    match result {
        Ok(_) => "key",
        Err(VerificationError::UnknownKeyId) => "unknown",
        Err(_) => "unavailable",
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}
