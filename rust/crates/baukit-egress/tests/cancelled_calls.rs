#![cfg(test)]
//! What a dropped call leaves behind in the circuit breaker and the in-flight cap.

use std::{
    net::IpAddr,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, Waker},
    time::Duration,
};

use baukit_egress::{
    BreakerPolicy, EgressError, EgressOptions, GuardedConnector, ResolveError, Resolver,
};
use proptest::prelude::*;
use tokio::{net::TcpStream, sync::oneshot};
use url::Url;

const MAX_IN_FLIGHT: usize = 3;
const FAILURES_TO_OPEN: u32 = 4;
const OPEN_FOR: Duration = Duration::from_secs(3_600);

type Call = Pin<Box<dyn Future<Output = Result<TcpStream, EgressError>> + Send>>;

/// Holds every lookup until the test lets it fail.
#[derive(Clone, Default)]
struct HeldResolver {
    held: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl HeldResolver {
    fn take(&self) -> Option<oneshot::Sender<()>> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Resolver for HeldResolver {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        let (release, released) = oneshot::channel();
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = Some(release);
        let _ = released.await;
        Err(ResolveError::not_found())
    }
}

#[derive(Clone, Debug)]
enum Step {
    Start,
    Fail(prop::sample::Index),
    Cancel(prop::sample::Index),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::Start),
        1 => any::<prop::sample::Index>().prop_map(Step::Fail),
        2 => any::<prop::sample::Index>().prop_map(Step::Cancel),
    ]
}

fn poll(call: &mut Call) -> Poll<Result<TcpStream, EgressError>> {
    call.as_mut().poll(&mut Context::from_waker(Waker::noop()))
}

fn start(connector: &GuardedConnector<HeldResolver>) -> Call {
    let connector = connector.clone();
    Box::pin(async move {
        let url = Url::parse("https://peer.test/").map_err(|_| EgressError::Resolve)?;
        connector.connect_tunnel(&url).await
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// A cancelled call gives its slot back at once and never counts as a failure.
    #[test]
    fn only_finished_calls_count(steps in prop::collection::vec(step(), 1..80)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let _entered = runtime.enter();
        let resolver = HeldResolver::default();
        let options = EgressOptions::default()
            .with_max_in_flight(MAX_IN_FLIGHT)?
            .with_circuit_breaker(BreakerPolicy {
                window: FAILURES_TO_OPEN,
                min_calls: FAILURES_TO_OPEN,
                open_base: OPEN_FOR,
                open_max: OPEN_FOR,
                ..BreakerPolicy::default()
            });
        let connector = GuardedConnector::with_resolver("held", resolver.clone(), options)?;
        let mut in_flight = Vec::new();
        let mut failures = 0;
        for step in steps {
            match step {
                Step::Start => {
                    let mut call = start(&connector);
                    match poll(&mut call) {
                        Poll::Pending => {
                            prop_assert!(in_flight.len() < MAX_IN_FLIGHT);
                            prop_assert!(failures < FAILURES_TO_OPEN);
                            let release = resolver.take();
                            prop_assert!(release.is_some(), "the call waits for its lookup");
                            in_flight.push((call, release));
                        }
                        Poll::Ready(Err(EgressError::Saturated)) => {
                            prop_assert_eq!(in_flight.len(), MAX_IN_FLIGHT);
                        }
                        Poll::Ready(Err(EgressError::CircuitOpen { .. })) => {
                            prop_assert_eq!(failures, FAILURES_TO_OPEN);
                        }
                        Poll::Ready(result) => prop_assert!(false, "unexpected answer: {:?}", result),
                    }
                }
                Step::Fail(pick) if !in_flight.is_empty() => {
                    let (mut call, release) = in_flight.swap_remove(pick.index(in_flight.len()));
                    drop(release);
                    prop_assert!(matches!(poll(&mut call), Poll::Ready(Err(EgressError::Resolve))));
                    failures = FAILURES_TO_OPEN.min(failures + 1);
                }
                Step::Cancel(pick) if !in_flight.is_empty() => {
                    drop(in_flight.swap_remove(pick.index(in_flight.len())));
                }
                Step::Fail(_) | Step::Cancel(_) => {}
            }
        }
    }
}
