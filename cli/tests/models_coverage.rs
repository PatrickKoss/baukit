#![cfg(test)]
//! `baukit models coverage` on a small repository with one traced model.
use std::{
    fs,
    process::{Command, Output},
};

use anyhow::Result;

const SPEC: &str = "IsGrab == IsEvent(\"Grab\")\nIsDrop == IsEvent(\"Drop\")\n";

struct Repository(tempfile::TempDir);

impl Repository {
    fn with_events(events: &[&str]) -> Result<Self> {
        let repository = Self(tempfile::tempdir()?);
        repository.write("models/Lease/Lease.tla", "")?;
        repository.write("models/Lease/LeaseTrace.tla", SPEC)?;
        repository.write("models/Lease/traces/golden.ndjson", &line("Drop"))?;
        for (index, event) in events.iter().enumerate() {
            repository.write(&format!("traces/Lease/run-{index}.ndjson"), &line(event))?;
        }
        Ok(repository)
    }

    fn write(&self, path: &str, text: &str) -> Result<()> {
        let path = self.0.path().join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(fs::write(path, text)?)
    }

    fn coverage(&self) -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_baukit"))
            .args(["models", "coverage", "traces"])
            .current_dir(self.0.path())
            .env("BAUKIT_GATE_COUNTS", self.0.path().join("counts"))
            .output()?)
    }
}

fn line(event: &str) -> String {
    format!(
        "{{\"v\":1,\"model\":\"Lease\",\"seq\":1,\"clock\":1,\"node\":\"n\",\"event\":\"{event}\",\"args\":{{}},\"state\":{{}}}}\n"
    )
}

fn assert_outcome(output: &Output, code: i32, wanted: &str) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(code), "{text}");
    assert!(text.contains(wanted), "no `{wanted}` in: {text}");
}

#[test]
fn traces_with_every_event_pass() -> Result<()> {
    let repository = Repository::with_events(&["Grab", "Drop"])?;
    assert_outcome(&repository.coverage()?, 0, "1 models and 2 events");
    let counts = fs::read_to_string(repository.0.path().join("counts"))?;
    assert_eq!(counts, "checked 2 trace events\n");
    Ok(())
}

#[test]
fn an_event_only_a_golden_trace_has_is_a_gap() -> Result<()> {
    let repository = Repository::with_events(&["Grab"])?;
    let wanted =
        "models: models/Lease/LeaseTrace.tla: trace-coverage: `Lease: Drop`: no test wrote";
    assert_outcome(&repository.coverage()?, 1, wanted);
    Ok(())
}

#[test]
fn a_model_without_a_fresh_trace_or_a_trace_spec_is_a_gap() -> Result<()> {
    let repository = Repository::with_events(&["Grab", "Drop"])?;
    repository.write("models/Inbox/Inbox.tla", "")?;
    assert_outcome(
        &repository.coverage()?,
        1,
        "model `Inbox`: has no trace spec",
    );
    repository.write("models/Inbox/InboxTrace.tla", SPEC)?;
    assert_outcome(
        &repository.coverage()?,
        1,
        "model `Inbox`: no test wrote a trace line",
    );
    Ok(())
}

#[test]
fn a_waiver_accepts_one_gap_and_goes_when_the_gap_does() -> Result<()> {
    let waiver = |event: &str| {
        format!(
            "[[models.waivers]]\nrule = \"trace-coverage\"\nmodel = \"Lease\"\n{event}reason = \"Not built yet.\"\n"
        )
    };
    let repository = Repository::with_events(&["Grab"])?;
    repository.write("baukit-check.toml", &waiver("event = \"Drop\"\n"))?;
    assert_outcome(&repository.coverage()?, 0, "models: 1 waived");

    repository.write("baukit-check.toml", &waiver(""))?;
    assert_outcome(&repository.coverage()?, 1, "`Lease: Drop`");

    let covered = Repository::with_events(&["Grab", "Drop"])?;
    covered.write("baukit-check.toml", &waiver("event = \"Drop\"\n"))?;
    assert_outcome(&covered.coverage()?, 1, "matches no finding; remove it");
    Ok(())
}

#[test]
fn a_missing_trace_directory_is_no_verdict() -> Result<()> {
    let repository = Repository::with_events(&[])?;
    assert_outcome(&repository.coverage()?, 2, "traces");
    Ok(())
}
