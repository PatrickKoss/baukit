use std::collections::BTreeSet;

use baukit_trace::{ASSERT_OUTPUT_ENV, always, reachable, sometimes, take_failures};

const CHILD_ENV: &str = "BAUKIT_TRACE_ASSERTION_OUTPUT_CHILD";
const TEST_NAME: &str = "assertion_output::each_process_writes_one_line_per_distinct_outcome";

fn run_assertions() {
    for value in 0..4_u32 {
        sometimes!(value == 3, "output.last");
        always!(value < 3, "output.small");
    }
    reachable!("output.reached");
    let _ = take_failures();
}

#[test]
fn each_process_writes_one_line_per_distinct_outcome() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os(CHILD_ENV).is_some() {
        run_assertions();
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", TEST_NAME, "--test-threads=1"])
        .env(ASSERT_OUTPUT_ENV, directory.path())
        .env(CHILD_ENV, "1")
        .status()?;
    assert!(status.success());

    let files: Vec<_> = std::fs::read_dir(directory.path())?.collect::<Result<_, _>>()?;
    assert_eq!(files.len(), 1);
    let path = files
        .first()
        .map(std::fs::DirEntry::path)
        .unwrap_or_default();
    assert!(path.to_string_lossy().ends_with(".jsonl"));
    let mut lines = BTreeSet::new();
    for line in std::fs::read_to_string(&path)?.lines() {
        let record: serde_json::Value = serde_json::from_str(line)?;
        lines.insert((
            record["kind"].as_str().unwrap_or_default().to_owned(),
            record["id"].as_str().unwrap_or_default().to_owned(),
            record["passed"].as_bool().unwrap_or_default(),
        ));
        assert!(
            record["file"]
                .as_str()
                .unwrap_or_default()
                .ends_with("assertion_output.rs")
        );
        assert!(record["line"].as_u64().unwrap_or_default() > 0);
    }
    let expected: BTreeSet<_> = [
        ("always", "output.small", false),
        ("always", "output.small", true),
        ("reachable", "output.reached", true),
        ("sometimes", "output.last", false),
        ("sometimes", "output.last", true),
    ]
    .into_iter()
    .map(|(kind, id, passed)| (kind.to_owned(), id.to_owned(), passed))
    .collect();
    assert_eq!(lines, expected);
    Ok(())
}
