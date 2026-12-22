use std::path::Path;
use std::process::Command;

use baukit_trace::{
    SelectedTraceSink, TRACE_DIR_ENV, TRACE_LOST_MESSAGE, TraceRecord, TraceRun, TraceSink,
};

const CHILD_ENV: &str = "BAUKIT_TRACE_LOST_OUTPUT_CHILD";
const TEST_NAME: &str = "trace_lost_output::a_failed_write_is_reported_once_on_stderr";
const RUN_NAME: &str = "lost_output";

async fn emit_three_events() -> Result<(), Box<dyn std::error::Error>> {
    let sink = SelectedTraceSink::from_env(TraceRun::new(RUN_NAME, 1)?);
    for _ in 0..3 {
        sink.emit(TraceRecord::new("SyncPull", "client", "Begin"))
            .await;
    }
    Ok(())
}

fn stderr_of_child(trace_dir: Option<&Path>) -> Result<String, Box<dyn std::error::Error>> {
    let mut child = Command::new(std::env::current_exe()?);
    child
        .args(["--exact", TEST_NAME, "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .env_remove(TRACE_DIR_ENV);
    if let Some(dir) = trace_dir {
        child.env(TRACE_DIR_ENV, dir);
    }
    let output = child.output()?;
    assert!(output.status.success());
    Ok(String::from_utf8(output.stderr)?)
}

#[tokio::test]
async fn a_failed_write_is_reported_once_on_stderr() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os(CHILD_ENV).is_some() {
        return emit_three_events().await;
    }
    let dir = tempfile::tempdir()?;
    let writable = stderr_of_child(Some(dir.path()))?;
    assert!(!writable.contains(TRACE_LOST_MESSAGE), "{writable}");
    assert!(!stderr_of_child(None)?.contains(TRACE_LOST_MESSAGE));

    let file = TraceRun::new(RUN_NAME, 1)?.file_path(dir.path(), "SyncPull");
    std::fs::remove_file(&file)?;
    std::os::unix::fs::symlink("/dev/full", &file)?;
    let full = stderr_of_child(Some(dir.path()))?;
    assert_eq!(full.matches(TRACE_LOST_MESSAGE).count(), 1, "{full}");
    assert!(full.contains(&file.display().to_string()), "{full}");
    Ok(())
}
