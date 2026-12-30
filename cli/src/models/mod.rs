//! `baukit models trace --collect`: merge the trace files every process wrote,
//! split them per model and entity, and check each part with
//! `models/trace-check.sh`. `baukit models check`: run TLC over every model.
//! `baukit models verify`: run the declared paired tests and check their traces.
//! `baukit models coverage`: name the models and events a test run wrote no trace of.

mod check;
mod coverage;
mod declaration;
mod merge;
mod mutants;
mod scripts;
mod verify;

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

pub use check::{ModelCheckRequest, check};
pub use coverage::{CoverageRequest, coverage};
pub use merge::{Projection, TraceLine, merge_dir, split};
pub use scripts::TlcSource;
use scripts::{
    BaukitSpecs, TRACE_SCRIPT, Workspace, golden_names, is_embedded_trace_spec, model_names,
};
pub(crate) use scripts::{embedded_register, is_embedded_model};
pub use verify::{VerifyRequest, verify};

use crate::tools::Fetch;

/// Inputs of one collect run.
#[derive(Clone, Debug)]
pub struct CollectRequest {
    /// Directory the processes wrote their NDJSON files into.
    pub dir: PathBuf,
    /// The `models/` directory that holds the trace specs. Its own `trace-check.sh` runs when
    /// it has one; otherwise the embedded copy does.
    pub models: PathBuf,
    /// Where the split files go. It is emptied first.
    pub out: PathBuf,
}

/// What a collect run found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectReport {
    pub lines: Vec<String>,
    pub failed: bool,
}

impl CollectReport {
    fn fail(&mut self, line: String) {
        self.lines.push(line);
        self.failed = true;
    }

    fn append(&mut self, other: Self) {
        self.lines.extend(other.lines);
        self.failed |= other.failed;
    }
}

/// Merges, splits and checks the traces under `request.dir`.
///
/// # Errors
/// Returns an error when the directory is missing or holds no trace, a line is
/// not a schema v1 object, a file cannot be written, TLC cannot be installed, or
/// `trace-check.sh` cannot start. A rejected trace is a finding in the report,
/// not an error.
pub fn collect<F: Fetch>(
    request: &CollectRequest,
    tlc: &TlcSource<'_, F>,
) -> Result<CollectReport> {
    if !request.dir.is_dir() {
        bail!("trace directory {} does not exist", request.dir.display());
    }
    let merged = merge_dir(&request.dir, &request.out)?;
    if merged.is_empty() {
        bail!("no trace lines under {}", request.dir.display());
    }
    if request.out.exists() {
        fs::remove_dir_all(&request.out)
            .with_context(|| format!("could not empty {}", request.out.display()))?;
    }
    let workspace = Workspace::open(&request.models, TRACE_SCRIPT, BaukitSpecs::Include, tlc)?;
    let mut written = Vec::new();
    for (model, lines) in &merged {
        let projection = projection(workspace.models(), model)?;
        for (entity, part) in split(lines, projection.as_ref()) {
            let path = request.out.join(model).join(format!("{entity}.ndjson"));
            write_part(&path, &part)?;
            written.push(path);
        }
    }
    let mut lines = vec![format!(
        "collected {} lines into {} files under {}",
        merged.values().map(Vec::len).sum::<usize>(),
        written.len(),
        request.out.display()
    )];
    let targets: Vec<PathBuf> = merged.keys().map(|model| request.out.join(model)).collect();
    let check = run_trace_script(&workspace, &targets)?;
    lines.extend(check.lines);
    Ok(CollectReport {
        lines,
        failed: check.failed,
    })
}

/// The split `models/<Model>/<Model>Trace.project` names, if any.
fn projection(models: &Path, model: &str) -> Result<Option<Projection>> {
    let path = models.join(model).join(format!("{model}Trace.project"));
    if !path.is_file() {
        return Ok(None);
    }
    let key = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    Ok(Projection::parse(&key))
}

fn write_part(path: &Path, part: &[TraceLine]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let text: String = part.iter().map(|line| format!("{}\n", line.text)).collect();
    fs::write(path, text).with_context(|| format!("write {}", path.display()))
}

/// Checks the golden traces in `models/<Name>/traces` against the spec of the product, or against
/// the one baukit ships when that folder has none. Traces without either spec are a finding.
///
/// # Errors
///
/// Returns an error when TLC cannot be installed or `trace-check.sh` cannot start.
pub fn check_golden<F: Fetch>(models: &Path, tlc: &TlcSource<'_, F>) -> Result<CollectReport> {
    let names = golden_names(models)?;
    if names.is_empty() {
        return Ok(CollectReport {
            lines: vec![format!(
                "no golden traces under {}; nothing to check",
                models.display()
            )],
            failed: false,
        });
    }
    if models.join(TRACE_SCRIPT).is_file() {
        let workspace = Workspace::open(models, TRACE_SCRIPT, BaukitSpecs::Leave, tlc)?;
        return run_trace_script(&workspace, &[]);
    }
    let own = model_names(models)?;
    let (checked, orphans): (Vec<_>, Vec<_>) = names
        .into_iter()
        .partition(|name| own.contains(name) || is_embedded_trace_spec(name));
    let mut report = CollectReport::default();
    for name in orphans {
        report.fail(format!(
            "FAIL  {name}/traces: no {name}Trace.tla in {}, and baukit ships none",
            models.join(&name).display()
        ));
    }
    if checked.is_empty() {
        return Ok(report);
    }
    let workspace = Workspace::open(models, TRACE_SCRIPT, BaukitSpecs::Include, tlc)?;
    let targets: Vec<PathBuf> = checked
        .iter()
        .map(|name| workspace.models().join(name).join("traces"))
        .collect();
    report.append(run_trace_script(&workspace, &targets)?);
    Ok(report)
}

fn run_trace_script(workspace: &Workspace, targets: &[PathBuf]) -> Result<CollectReport> {
    let output = workspace
        .command(TRACE_SCRIPT)
        .args(targets)
        .output()
        .with_context(|| format!("could not run {TRACE_SCRIPT}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        return Ok(CollectReport {
            lines: stdout.lines().map(str::to_owned).collect(),
            failed: false,
        });
    }
    let mut lines = rejections(&stdout);
    if lines.is_empty() {
        lines.push(format!(
            "trace-check.sh failed without a verdict: {}{}",
            stdout.trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(CollectReport {
        lines,
        failed: true,
    })
}

/// Every `FAIL` line, sorted by path, each with its first unmatched line and the event of that
/// line. `trace-check.sh` checks files in parallel, so its own output order is not stable.
fn rejections(stdout: &str) -> Vec<String> {
    let mut failures: Vec<(&str, Option<&str>)> = Vec::new();
    let mut rows = stdout.lines().peekable();
    while let Some(row) = rows.next() {
        if !row.starts_with("FAIL") {
            continue;
        }
        let detail = rows.next_if(|next| next.starts_with("line "));
        failures.push((row, detail));
    }
    failures.sort_unstable();
    let mut lines = Vec::new();
    for (row, detail) in failures {
        lines.push(row.to_owned());
        lines.extend(detail.map(str::to_owned));
        lines.extend(
            detail
                .and_then(event_of)
                .map(|event| format!("event: {event}")),
        );
    }
    lines
}

fn event_of(detail: &str) -> Option<String> {
    let (_, json) = detail.split_once(": ")?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value.get("event")?.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::rejections;

    #[test]
    fn every_rejection_is_reported_by_path_with_its_event() {
        let stdout = "ok    out/JobLease/c.ndjson (accepted)\n\
FAIL  out/JobLease/b.ndjson: expected accepted, got rejected at line 2\n\
line 2: {\"v\":1,\"event\":\"Complete\"}\n\
FAIL  out/JobLease/a.ndjson: expected accepted, got rejected at line 1\n\
line 1: {\"v\":1,\"event\":\"Claim\"}\n";
        assert_eq!(
            rejections(stdout),
            vec![
                "FAIL  out/JobLease/a.ndjson: expected accepted, got rejected at line 1".to_owned(),
                "line 1: {\"v\":1,\"event\":\"Claim\"}".to_owned(),
                "event: Claim".to_owned(),
                "FAIL  out/JobLease/b.ndjson: expected accepted, got rejected at line 2".to_owned(),
                "line 2: {\"v\":1,\"event\":\"Complete\"}".to_owned(),
                "event: Complete".to_owned(),
            ]
        );
    }

    #[test]
    fn a_failure_without_a_line_is_reported() {
        let stdout = "FAIL  out/X/all.ndjson: missing XTrace.tla or XTrace.cfg\n";
        assert_eq!(
            rejections(stdout),
            vec!["FAIL  out/X/all.ndjson: missing XTrace.tla or XTrace.cfg".to_owned()]
        );
    }
}
