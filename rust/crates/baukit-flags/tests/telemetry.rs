//! Each evaluation emits the semconv event and counts the evaluation.

use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
};

use baukit_flags::{
    EvaluationContext, FEATURE_FLAG_EVALUATIONS_TOTAL, FlagPort, Flags, StaticFlags,
};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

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
fn an_evaluation_emits_an_event_and_a_counter() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(move || writer.clone())
        .finish();
    let flags = Flags::Static(StaticFlags::new().with_value("new-checkout", true));
    tracing::subscriber::with_default(subscriber, || {
        metrics::with_local_recorder(&recorder, || {
            runtime.block_on(flags.evaluate("new-checkout", false, &EvaluationContext::new()))
        })
    });

    let logged = String::from_utf8(
        buffer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    )?;
    let event: serde_json::Value = serde_json::from_str(logged.trim())?;
    let fields = &event["fields"];
    assert_eq!(fields["message"], "feature_flag.evaluation");
    assert_eq!(fields["feature_flag.key"], "new-checkout");
    assert_eq!(fields["feature_flag.provider.name"], "static");
    assert_eq!(fields["feature_flag.result.reason"], "STATIC");

    let counted = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .find_map(|(key, _, _, value)| {
            let labels: Vec<(String, String)> = key
                .key()
                .labels()
                .map(|label| (label.key().to_owned(), label.value().to_owned()))
                .collect();
            (key.key().name() == FEATURE_FLAG_EVALUATIONS_TOTAL).then_some((labels, value))
        });
    let Some((labels, DebugValue::Counter(count))) = counted else {
        return Err("no evaluation counter".into());
    };
    assert_eq!(count, 1);
    assert!(labels.contains(&("key".to_owned(), "new-checkout".to_owned())));
    assert!(labels.contains(&("reason".to_owned(), "STATIC".to_owned())));
    Ok(())
}
