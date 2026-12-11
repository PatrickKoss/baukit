use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use baukit_trace::{
    ASSERTION_FAILURES_METRIC, AssertionKind, always, reachable, sometimes, take_failures,
    unreachable,
};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = take_failures();
    guard
}

#[test]
fn each_macro_returns_whether_it_held() {
    let _guard = serial();
    assert!(always!(1 + 1 == 2, "test.always_true"));
    assert!(!always!(1 + 1 == 3, "test.always_false"));
    assert!(sometimes!(true, "test.sometimes_true"));
    assert!(!sometimes!(false, "test.sometimes_false"));
    assert!(reachable!("test.reachable"));
    assert!(!unreachable!("test.unreachable"));
}

#[test]
fn only_a_false_always_and_a_reached_unreachable_fail() {
    let _guard = serial();
    always!(true, "test.held");
    sometimes!(false, "test.not_yet");
    reachable!("test.reached");
    for attempt in 0..2_u32 {
        always!(attempt > 5, "test.broken", { attempt: attempt });
    }
    unreachable!("test.never");

    let failures: Vec<_> = take_failures()
        .into_iter()
        .map(|failure| (failure.kind, failure.id, failure.count))
        .collect();
    assert_eq!(
        failures,
        vec![
            (AssertionKind::Always, "test.broken", 2),
            (AssertionKind::Unreachable, "test.never", 1),
        ]
    );
    assert!(take_failures().is_empty());
}

#[test]
fn a_failure_counts_with_the_literal_id_and_the_kind() {
    let _guard = serial();
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || {
        always!(true, "test.metric_held");
        always!(false, "test.metric_failed");
        unreachable!("test.metric_reached");
    });
    let _ = take_failures();

    let mut series: Vec<_> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, _, _, _)| key.key().name() == ASSERTION_FAILURES_METRIC)
        .map(|(key, _, _, value)| {
            let labels: Vec<_> = key
                .key()
                .labels()
                .map(|label| format!("{}={}", label.key(), label.value()))
                .collect();
            (labels, value)
        })
        .collect();
    series.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        series,
        vec![
            (
                vec!["id=test.metric_failed".to_owned(), "kind=always".to_owned()],
                DebugValue::Counter(1)
            ),
            (
                vec![
                    "id=test.metric_reached".to_owned(),
                    "kind=unreachable".to_owned()
                ],
                DebugValue::Counter(1)
            ),
        ]
    );
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failure_logs_an_error_with_its_fields_and_a_pass_logs_nothing() {
    let _guard = serial();
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        always!(true, "test.log_held");
        always!(false, "test.log_failed", { attempt: 3_u32 });
    });
    let _ = take_failures();

    let output = String::from_utf8(
        buffer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    )
    .unwrap_or_default();
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines.len(), 1, "{output}");
    let line = lines.first().copied().unwrap_or_default();
    assert!(
        line.contains("ERROR baukit::assert:") && line.ends_with("assertion failed"),
        "{line}"
    );
    assert!(line.contains("assertion.id=test.log_failed"), "{line}");
    assert!(line.contains("assertion.kind=always"), "{line}");
    assert!(line.contains("assertion.attempt=3"), "{line}");
}
