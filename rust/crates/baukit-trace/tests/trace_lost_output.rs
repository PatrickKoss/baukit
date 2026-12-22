use std::path::Path;
use std::process::Command;

use baukit_trace::{
    SelectedTraceSink, TRACE_DIR_ENV, TraceRecord, TraceRun, TraceSink, report_lost_events,
};

/// `TRACE_LOST` of `scripts/trace-e2e.sh`.
const TRACE_LOST_MESSAGE: &str = "baukit-trace lost events after an error";

const CHILD_ENV: &str = "BAUKIT_TRACE_LOST_OUTPUT_CHILD";
const WRITE_TEST: &str = "trace_lost_output::a_failed_write_is_reported_once_on_stderr";
const REPORT_TEST: &str = "trace_lost_output::a_reported_loss_reaches_stderr_with_its_reason";
const RUN_NAME: &str = "lost_output";

async fn emit_three_events() -> Result<(), Box<dyn std::error::Error>> {
    let sink = SelectedTraceSink::from_env(TraceRun::new(RUN_NAME, 1)?);
    for _ in 0..3 {
        sink.emit(TraceRecord::new("SyncPull", "client", "Begin"))
            .await;
    }
    Ok(())
}

fn stderr_of_child(
    test: &str,
    trace_dir: Option<&Path>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut child = Command::new(std::env::current_exe()?);
    child
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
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
    let writable = stderr_of_child(WRITE_TEST, Some(dir.path()))?;
    assert!(!writable.contains(TRACE_LOST_MESSAGE), "{writable}");
    assert!(!stderr_of_child(WRITE_TEST, None)?.contains(TRACE_LOST_MESSAGE));

    let file = TraceRun::new(RUN_NAME, 1)?.file_path(dir.path(), "SyncPull");
    std::fs::remove_file(&file)?;
    std::os::unix::fs::symlink("/dev/full", &file)?;
    let full = stderr_of_child(WRITE_TEST, Some(dir.path()))?;
    assert_eq!(full.matches(TRACE_LOST_MESSAGE).count(), 1, "{full}");
    assert!(full.contains(&file.display().to_string()), "{full}");
    Ok(())
}

#[test]
fn a_reported_loss_reaches_stderr_with_its_reason() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os(CHILD_ENV).is_some() {
        report_lost_events("the owner stopped");
        return Ok(());
    }
    let stderr = stderr_of_child(REPORT_TEST, None)?;
    let line = format!("{TRACE_LOST_MESSAGE}: the owner stopped\n");
    assert_eq!(
        stderr.matches(&line).count(),
        usize::from(cfg!(feature = "trace-validation")),
        "{stderr}"
    );
    Ok(())
}
