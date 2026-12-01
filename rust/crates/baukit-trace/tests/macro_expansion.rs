//! `trace_event!` emits with the `trace-validation` feature and expands to
//! nothing without it.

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
