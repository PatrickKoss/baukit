//! `trace_event!` writes to the sink with the `trace-validation` feature and
//! evaluates no sink, `args` or `state` argument without it.

use std::cell::Cell;

use baukit_trace::{NdjsonFileSink, TraceRun, TraceSink, trace_event};

#[tokio::test]
async fn macro_matches_the_feature() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), TraceRun::new("macro", 5).unwrap());
    let flag = Cell::new(false);
    trace_event!(sink, model: "JobLease", node: "w1", event: "Claim",
        vc: { "w1" => 2, "api" => 1 },
        args: { job: "j-1", counted: { flag.set(true); 1_i64 } },
        state: { status: "running", nested: vec![1_i64, 2] });
    trace_event!(&sink, model: "JobLease", node: "w1", event: "Complete", args: {}, state: {},);
    assert!(sink.finish().await.is_ok());

    let path = dir.path().join("JobLease/macro-5.ndjson");
    if cfg!(feature = "trace-validation") {
        assert!(flag.get());
        let lines = std::fs::read_to_string(path).unwrap();
        assert_eq!(
            lines,
            "{\"v\":1,\"model\":\"JobLease\",\"seq\":1,\"clock\":1,\"vc\":{\"api\":1,\"w1\":2},\"node\":\"w1\",\
             \"event\":\"Claim\",\"args\":{\"counted\":1,\"job\":\"j-1\"},\"state\":{\"nested\":[1,2],\"status\":\"running\"}}\n\
             {\"v\":1,\"model\":\"JobLease\",\"seq\":2,\"clock\":2,\"node\":\"w1\",\"event\":\"Complete\",\"args\":{},\"state\":{}}\n"
        );
    } else {
        assert!(
            !flag.get(),
            "the macro evaluated an argument with the feature off"
        );
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn macro_seq_arm_writes_the_given_seq() {
    let dir = tempfile::tempdir().unwrap();
    let sink = NdjsonFileSink::new(dir.path(), TraceRun::new("macro_seq", 1).unwrap());
    let seq = Cell::new(0_u64);
    trace_event!(sink, seq: { seq.set(12); 12_u64 }, model: "JobLease", node: "w1", event: "Claim",
        args: {}, state: {});
    assert!(sink.finish().await.is_ok());
    let path = dir.path().join("JobLease/macro_seq-1.ndjson");
    if cfg!(feature = "trace-validation") {
        assert_eq!(seq.get(), 12);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "{\"v\":1,\"model\":\"JobLease\",\"seq\":12,\"clock\":1,\"node\":\"w1\",\"event\":\"Claim\",\"args\":{},\"state\":{}}\n"
        );
    } else {
        assert_eq!(seq.get(), 0, "the macro evaluated seq with the feature off");
        assert!(!path.exists());
    }
}
