#![cfg(test)]
//! `baukit models trace --collect`: merge order, split, a rejected part and a
//! missing directory. A stand-in `trace-check.sh` reports the verdicts, so the
//! tests run without TLC; the `model-traces` gate step runs the real one.
use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result};

const FINDINGS_EXIT: i32 = 1;
const USAGE_EXIT: i32 = 2;

/// Rejects the first line of a file whose events include `Bad`, accepts the rest.
const TRACE_CHECK: &str = r#"#!/bin/sh
status=0
for dir in "$@"; do
    for file in "$dir"/*.ndjson; do
        line=$(grep -n '"event":"Bad"' "$file" | head -n 1 | cut -d: -f1)
        if [ -n "$line" ]; then
            printf 'FAIL  %s: expected accepted, got rejected at line %s\n' "$file" "$line"
            printf 'line %s: %s\n' "$line" "$(sed -n "${line}p" "$file")"
            status=1
        else
            printf 'ok    %s (accepted)\n' "$file"
        fi
    done
done
exit $status
"#;

fn line(seq: u64, clock: u64, node: &str, event: &str, job: Option<&str>) -> String {
    let args = job.map_or_else(String::new, |job| format!("\"job\":\"{job}\""));
    format!(
        "{{\"v\":1,\"model\":\"JobLease\",\"seq\":{seq},\"clock\":{clock},\"node\":\"{node}\",\"event\":\"{event}\",\"args\":{{{args}}},\"state\":{{}}}}"
    )
}

fn models(root: &Path) -> Result<std::path::PathBuf> {
    let models = root.join("models");
    fs::create_dir_all(models.join("JobLease"))?;
    fs::write(models.join("JobLease/JobLeaseTrace.project"), "job\n")?;
    fs::write(models.join("trace-check.sh"), TRACE_CHECK)?;
    Ok(models)
}

fn write_lines(path: &Path, lines: &[String]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        path,
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )?;
    Ok(())
}

fn collect(traces: &Path, models: &Path, out: &Path) -> Result<(i32, String, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["models", "trace", "--collect"])
        .arg(traces)
        .arg("--models")
        .arg(models)
        .arg("--out")
        .arg(out)
        .env("TLA2TOOLS_JAR", "unused-by-the-stand-in.jar")
        .output()?;
    Ok((
        output.status.code().context("baukit was killed")?,
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
    ))
}

fn events(path: &Path) -> Result<Vec<String>> {
    fs::read_to_string(path)?
        .lines()
        .map(|row| {
            let value: serde_json::Value = serde_json::from_str(row)?;
            Ok(format!(
                "{}:{}:{}",
                value["seq"],
                value["clock"],
                value["event"].as_str().unwrap_or_default()
            ))
        })
        .collect()
}

#[test]
fn merges_by_seq_then_clock_and_splits_by_job() -> Result<()> {
    let root = tempfile::tempdir()?;
    let traces = root.path().join("traces");
    write_lines(
        &traces.join("JobLease/api-0.ndjson"),
        &[
            line(1, 1, "api", "Enqueue", Some("a")),
            line(2, 2, "api", "Enqueue", Some("b")),
        ],
    )?;
    write_lines(
        &traces.join("JobLease/worker-w1-0.ndjson"),
        &[
            line(3, 2, "w1", "Claim", Some("a")),
            line(3, 3, "w1", "Note", Some("a")),
            line(6, 4, "w1", "Complete", Some("a")),
        ],
    )?;
    write_lines(
        &traces.join("nested/worker-w2-0.ndjson"),
        &[
            line(4, 3, "w2", "Claim", Some("b")),
            line(5, 4, "w2", "Complete", Some("b")),
            line(5, 5, "w2", "Idle", None),
        ],
    )?;
    let out = root.path().join("split");
    let (code, stdout, stderr) = collect(&traces, &models(root.path())?, &out)?;
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(
        stdout.contains("collected 8 lines into 3 files"),
        "{stdout}"
    );
    assert_eq!(
        events(&out.join("JobLease/a.ndjson"))?,
        ["1:1:Enqueue", "3:2:Claim", "3:3:Note", "6:4:Complete"]
    );
    assert_eq!(
        events(&out.join("JobLease/b.ndjson"))?,
        ["2:2:Enqueue", "4:3:Claim", "5:4:Complete"]
    );
    assert_eq!(events(&out.join("JobLease/no-job.ndjson"))?, ["5:5:Idle"]);
    Ok(())
}

fn sync_line(seq: u64, event: &str, owner: &str, client: Option<&str>) -> String {
    let client = client.map_or_else(String::new, |client| format!(",\"client\":\"{client}\""));
    format!(
        "{{\"v\":1,\"model\":\"SyncPull\",\"seq\":{seq},\"clock\":{seq},\"node\":\"api\",\"event\":\"{event}\",\"args\":{{\"owner\":\"{owner}\"{client}}},\"state\":{{}}}}"
    )
}

#[test]
fn a_view_key_gives_each_client_the_owners_shared_lines() -> Result<()> {
    let root = tempfile::tempdir()?;
    let traces = root.path().join("traces");
    write_lines(
        &traces.join("SyncPull/api-0.ndjson"),
        &[
            sync_line(1, "WriteOne", "o1", None),
            sync_line(2, "Begin", "o1", Some("phone")),
            sync_line(3, "Begin", "o1", Some("laptop")),
            sync_line(4, "WriteOne", "o1", None),
            sync_line(5, "Finish", "o1", Some("phone")),
            sync_line(6, "WriteOne", "o2", None),
        ],
    )?;
    let models = models(root.path())?;
    fs::create_dir_all(models.join("SyncPull"))?;
    fs::write(
        models.join("SyncPull/SyncPullTrace.project"),
        "owner client\n",
    )?;
    let out = root.path().join("split");
    let (code, stdout, stderr) = collect(&traces, &models, &out)?;
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(
        events(&out.join("SyncPull/o1.phone.ndjson"))?,
        ["1:1:WriteOne", "2:2:Begin", "4:4:WriteOne", "5:5:Finish"]
    );
    assert_eq!(
        events(&out.join("SyncPull/o1.laptop.ndjson"))?,
        ["1:1:WriteOne", "3:3:Begin", "4:4:WriteOne"]
    );
    assert_eq!(events(&out.join("SyncPull/o2.ndjson"))?, ["6:6:WriteOne"]);
    assert!(!out.join("SyncPull/o1.ndjson").exists());
    Ok(())
}

#[test]
fn a_model_without_a_project_file_stays_one_part_and_old_output_is_removed() -> Result<()> {
    let root = tempfile::tempdir()?;
    let traces = root.path().join("traces");
    let models = models(root.path())?;
    fs::remove_file(models.join("JobLease/JobLeaseTrace.project"))?;
    write_lines(
        &traces.join("JobLease/w1-0.ndjson"),
        &[
            line(2, 1, "w1", "Claim", Some("a")),
            line(1, 1, "api", "Enqueue", Some("b")),
        ],
    )?;
    let out = root.path().join("split");
    write_lines(
        &out.join("JobLease/stale.ndjson"),
        &[line(9, 9, "w9", "Bad", None)],
    )?;
    let (code, stdout, stderr) = collect(&traces, &models, &out)?;
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(!out.join("JobLease/stale.ndjson").exists());
    assert_eq!(
        events(&out.join("JobLease/all.ndjson"))?,
        ["1:1:Enqueue", "2:1:Claim"]
    );
    Ok(())
}

#[test]
fn a_rejected_part_fails_with_its_file_line_and_event() -> Result<()> {
    let root = tempfile::tempdir()?;
    let traces = root.path().join("traces");
    write_lines(
        &traces.join("JobLease/w1-0.ndjson"),
        &[
            line(1, 1, "w1", "Claim", Some("a")),
            line(2, 2, "w1", "Claim", Some("z")),
            line(3, 3, "w1", "Bad", Some("z")),
            line(4, 4, "w1", "Bad", Some("y")),
        ],
    )?;
    let out = root.path().join("split");
    let (code, stdout, stderr) = collect(&traces, &models(root.path())?, &out)?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}{stderr}");
    let failure = format!(
        "FAIL  {}: expected accepted, got rejected at line 1",
        out.join("JobLease/y.ndjson").display()
    );
    assert!(stdout.contains(&failure), "{stdout}");
    let second = format!(
        "FAIL  {}: expected accepted, got rejected at line 2",
        out.join("JobLease/z.ndjson").display()
    );
    assert!(stdout.contains(&second), "every rejected file: {stdout}");
    assert_eq!(stdout.matches("event: Bad").count(), 2, "{stdout}");
    Ok(())
}

#[test]
fn a_missing_directory_is_a_usage_error() -> Result<()> {
    let root = tempfile::tempdir()?;
    let missing = root.path().join("absent");
    let (code, stdout, stderr) =
        collect(&missing, &models(root.path())?, &root.path().join("split"))?;
    assert_eq!(code, USAGE_EXIT, "{stdout}{stderr}");
    assert!(stderr.contains("does not exist"), "{stderr}");
    Ok(())
}

#[test]
fn a_line_without_seq_is_a_usage_error() -> Result<()> {
    let root = tempfile::tempdir()?;
    let traces = root.path().join("traces");
    write_lines(
        &traces.join("JobLease/w1-0.ndjson"),
        &["{\"v\":1,\"model\":\"JobLease\",\"clock\":1,\"node\":\"w1\",\"event\":\"Claim\",\"args\":{},\"state\":{}}".to_owned()],
    )?;
    let (code, _stdout, stderr) =
        collect(&traces, &models(root.path())?, &root.path().join("split"))?;
    assert_eq!(code, USAGE_EXIT, "{stderr}");
    assert!(stderr.contains("w1-0.ndjson:1: no seq"), "{stderr}");
    Ok(())
}
