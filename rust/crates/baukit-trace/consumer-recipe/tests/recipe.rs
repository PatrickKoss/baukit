use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use baukit_trace_consumer_recipe::Lease;

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

#[cfg(not(feature = "trace-validation"))]
#[test]
fn lease_works_without_a_sink_when_the_feature_is_off() {
    let mut lease = Lease::default();
    assert!(block_on(lease.claim("w1", ready(true))));
    assert!(!block_on(lease.claim("w2", ready(true))));
    assert_eq!(lease.holder(), Some("w1"));
}

#[cfg(feature = "trace-validation")]
#[test]
fn lease_writes_one_line_per_committed_claim_when_the_feature_is_on() {
    use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink};

    let dir = tempfile::tempdir().unwrap();
    let run = TraceRun::new("recipe", 42).unwrap();
    let mut lease = Lease::with_trace(SelectedTraceSink::from_dir(
        Some(dir.path().as_os_str()),
        run,
    ));
    assert!(!block_on(lease.claim("w1", ready(false))));
    assert!(block_on(lease.claim("w1", ready(true))));
    assert!(!block_on(lease.claim("w2", ready(true))));
    assert!(block_on(lease.trace().finish()).is_ok());

    let written = std::fs::read_to_string(dir.path().join("JobLease/recipe-42.ndjson")).unwrap();
    assert_eq!(
        written,
        "{\"v\":1,\"model\":\"JobLease\",\"seq\":1,\"clock\":1,\"node\":\"w1\",\"event\":\"Claim\",\
         \"args\":{\"worker\":\"w1\"},\"state\":{\"attempt\":1,\"locked_by\":\"w1\"}}\n"
    );
}
