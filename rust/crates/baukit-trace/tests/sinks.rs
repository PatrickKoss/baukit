use std::ffi::OsStr;

use baukit_trace::{
    LamportClock, NdjsonFileSink, NoopTraceSink, SelectedTraceSink, SeqCounter, TraceError,
    TraceRecord, TraceRun, TraceSink, encode_line,
};

fn run(seed: u64) -> Result<TraceRun, TraceError> {
    TraceRun::new("lease_claims", seed)
}

fn read_lines(path: &std::path::Path) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(str::to_owned)
        .collect())
}

#[test]
fn lamport_clock_ticks_and_jumps_past_observed_time() {
    let mut clock = LamportClock::new();
    assert_eq!(clock.tick().ok(), Some(1));
    assert_eq!(clock.observe(10).ok(), Some(11));
    assert_eq!(clock.observe(3).ok(), Some(12));
    assert_eq!(clock.now(), 12);
}

#[test]
fn lamport_clock_reports_overflow() {
    let mut clock = LamportClock::new();
    assert!(clock.observe(u64::MAX).is_err());
}

#[test]
fn seq_counter_starts_at_one() {
    let mut seq = SeqCounter::new();
    assert_eq!(seq.next_seq().ok(), Some(1));
    assert_eq!(seq.next_seq().ok(), Some(2));
}

#[test]
fn trace_run_rejects_path_like_test_names() {
    for bad in ["", "../escape", "a/b", "with space"] {
        assert!(
            matches!(TraceRun::new(bad, 1), Err(TraceError::InvalidName { .. })),
            "{bad}"
        );
    }
}

#[test]
fn an_invalid_key_or_name_is_described_without_its_text() {
    let secret = "jo@example.org";
    let record = |model: &str, node: &str, event: &str| TraceRecord::new(model, node, event);
    let of = |record: TraceRecord| encode_line(1, 1, &record).unwrap_err();
    let cases = [
        (
            of(record("JobLease", "w1", "Claim").arg(format!("{secret} x"), 1)),
            "invalid key, the character at byte 14 is not allowed: \
             keys are printable ASCII without space, quote or backslash",
        ),
        (
            of(record("JobLease", "w1", "Claim").arg("", 1)),
            "invalid key, it is empty: keys are printable ASCII without space, quote or backslash",
        ),
        (
            of(record(secret, "w1", "Claim")),
            "invalid model, the character at byte 2 is not allowed",
        ),
        (
            of(record("JobLease", "w1", "1Claim")),
            "invalid event, the character at byte 0 is not allowed",
        ),
        (
            of(record("JobLease", "", "Claim")),
            "invalid node, it is empty",
        ),
        (
            TraceRun::new(secret, 1).unwrap_err(),
            "invalid test, the character at byte 2 is not allowed",
        ),
    ];
    for (error, message) in cases {
        assert_eq!(error.to_string(), message);
        assert!(!format!("{error:?}").contains("jo@"), "{error:?}");
    }
}

#[tokio::test]
async fn file_sink_writes_one_file_per_model_with_its_own_seq() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(7).unwrap());
    sink.emit(TraceRecord::new("JobLease", "w1", "Claim").arg("job", "j-1"))
        .await;
    sink.emit(TraceRecord::new("SyncPull", "w1", "Begin")).await;
    sink.observe_clock(10).await;
    sink.emit(TraceRecord::new("JobLease", "w1", "Complete").state("status", "succeeded"))
        .await;
    assert!(sink.finish().await.is_ok());

    let jobs = read_lines(&dir.path().join("JobLease/lease_claims-7.ndjson")).unwrap();
    assert_eq!(
        jobs,
        [
            r#"{"v":1,"model":"JobLease","seq":1,"clock":1,"node":"w1","event":"Claim","args":{"job":"j-1"},"state":{}}"#,
            r#"{"v":1,"model":"JobLease","seq":2,"clock":12,"node":"w1","event":"Complete","args":{},"state":{"status":"succeeded"}}"#,
        ]
    );
    let pulls = read_lines(&dir.path().join("SyncPull/lease_claims-7.ndjson")).unwrap();
    assert_eq!(
        pulls,
        [
            r#"{"v":1,"model":"SyncPull","seq":1,"clock":2,"node":"w1","event":"Begin","args":{},"state":{}}"#
        ]
    );
}

#[tokio::test]
async fn file_sink_keeps_the_first_error_and_stops_writing() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(1).unwrap());
    sink.emit(TraceRecord::new("JobLease", "w1", "Claim")).await;
    sink.emit(TraceRecord::new("JobLease", "w1", "Claim").arg("bad key", 1))
        .await;
    sink.emit(TraceRecord::new("JobLease", "w1", "Fail")).await;
    assert!(matches!(
        sink.finish().await,
        Err(TraceError::InvalidKey(_))
    ));
    assert_eq!(
        read_lines(&dir.path().join("JobLease/lease_claims-1.ndjson"))
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn file_sink_rejects_a_model_that_is_not_a_path_safe_name() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(1).unwrap());
    sink.emit(TraceRecord::new("../JobLease", "w1", "Claim"))
        .await;
    assert!(matches!(
        sink.finish().await,
        Err(TraceError::InvalidName { field: "model", .. })
    ));
    assert_eq!(
        std::fs::read_dir(dir.path()).map(Iterator::count).ok(),
        Some(0)
    );
}

#[tokio::test]
async fn file_sink_reports_io_errors() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("JobLease");
    std::fs::write(&blocker, "not a directory").unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(1).unwrap());
    sink.emit(TraceRecord::new("JobLease", "w1", "Claim")).await;
    assert!(matches!(sink.finish().await, Err(TraceError::Io { .. })));
}

#[tokio::test]
async fn noop_sink_accepts_anything() {
    let sink = NoopTraceSink;
    sink.emit(TraceRecord::new("not valid", "", "")).await;
    assert!(sink.finish().await.is_ok());
}

#[tokio::test]
async fn selected_sink_writes_files_only_when_a_directory_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let sink = SelectedTraceSink::from_dir(Some(dir.path().as_os_str()), run(3).unwrap());
    assert!(matches!(sink, SelectedTraceSink::File(_)));
    sink.emit(TraceRecord::new("JobLease", "w1", "Claim")).await;
    assert!(sink.finish().await.is_ok());
    assert_eq!(
        read_lines(&dir.path().join("JobLease/lease_claims-3.ndjson"))
            .unwrap()
            .len(),
        1
    );

    assert!(matches!(
        SelectedTraceSink::from_dir(Some(OsStr::new("")), run(3).unwrap()),
        SelectedTraceSink::Noop(_)
    ));
    assert!(matches!(
        SelectedTraceSink::from_dir(None, run(3).unwrap()),
        SelectedTraceSink::Noop(_)
    ));
}

#[tokio::test]
async fn shared_seq_is_written_as_given_and_local_events_repeat_it() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(3).unwrap());
    sink.emit(TraceRecord::new("JobLease", "w1", "Enqueue"))
        .await;
    sink.emit_with_seq(TraceRecord::new("JobLease", "w1", "Claim"), 41)
        .await;
    sink.emit(TraceRecord::new("JobLease", "w1", "Sweep")).await;
    sink.emit_with_seq(TraceRecord::new("JobLease", "w1", "Complete"), 57)
        .await;
    sink.finish().await.unwrap();
    let lines = read_lines(&dir.path().join("JobLease/lease_claims-3.ndjson")).unwrap();
    let seq_clock: Vec<(u64, u64)> = lines
        .iter()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            (
                value["seq"].as_u64().unwrap(),
                value["clock"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(seq_clock, vec![(1, 1), (41, 2), (41, 3), (57, 4)]);
}

#[tokio::test]
async fn shared_seq_of_zero_fails_the_trace() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), run(4).unwrap());
    sink.emit_with_seq(TraceRecord::new("JobLease", "w1", "Claim"), 0)
        .await;
    assert!(matches!(
        sink.finish().await,
        Err(TraceError::OutOfRange { field: "seq", .. })
    ));
}

#[tokio::test]
async fn send_clock_ticks_and_the_receiver_moves_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let sender = NdjsonFileSink::new(dir.path(), run(5).unwrap());
    let receiver = NdjsonFileSink::new(dir.path(), run(6).unwrap());
    sender
        .emit(TraceRecord::new("JobLease", "api", "Enqueue"))
        .await;
    let sent = sender.send_clock().await;
    assert_eq!(sent, 2);
    receiver.observe_clock(sent).await;
    receiver
        .emit(TraceRecord::new("JobLease", "w1", "Claim"))
        .await;
    receiver.finish().await.unwrap();
    let lines = read_lines(&dir.path().join("JobLease/lease_claims-6.ndjson")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(value["clock"].as_u64(), Some(4));
}

#[tokio::test]
async fn noop_sink_sends_clock_zero() {
    assert_eq!(NoopTraceSink.send_clock().await, 0);
    NoopTraceSink
        .emit_with_seq(TraceRecord::new("JobLease", "w1", "Claim"), 9)
        .await;
    assert!(NoopTraceSink.finish().await.is_ok());
}

#[tokio::test]
async fn encoded_lines_share_the_clock_and_are_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let sink = SelectedTraceSink::from_dir(Some(dir.path().as_os_str()), run(8).unwrap());
    sink.emit(TraceRecord::new("JobLease", "w1", "Sweep")).await;
    let line = sink
        .encode_with_seq(&TraceRecord::new("JobLease", "w1", "Claim"), 41)
        .unwrap()
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        (value["seq"].as_u64(), value["clock"].as_u64()),
        (Some(41), Some(2))
    );
    assert_eq!(sink.process().as_deref(), Some("lease_claims-8"));
    let written = read_lines(&dir.path().join("JobLease/lease_claims-8.ndjson")).unwrap();
    assert_eq!(written.len(), 1, "the encoded line stays with its caller");
    assert!(matches!(
        sink.encode_with_seq(&TraceRecord::new("../x", "w1", "Claim"), 1),
        Err(TraceError::InvalidName { field: "model", .. })
    ));
}

#[test]
fn noop_sink_encodes_nothing() {
    let sink = SelectedTraceSink::default();
    assert_eq!(
        sink.encode_with_seq(&TraceRecord::new("JobLease", "w1", "Claim"), 1)
            .unwrap(),
        None
    );
    assert_eq!(sink.process(), None);
}
