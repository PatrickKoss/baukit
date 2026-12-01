//! `baukit policy check`: renders `baukit-app` with the product's values and overlays, then runs
//! the embedded cluster policies and the cross-resource bundle checks with `kyverno apply`.

mod bundle;
mod embedded;
mod render;
mod report;
mod resources;
mod tools;
mod values;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::check::CheckConfig;
pub use report::{Finding, Outcome};
pub use tools::{ProcessTools, ToolOutput, Tools};

const CHART: &str = "deploy/chart/baukit-app";

#[derive(Debug, Clone)]
pub struct PolicyCheckRequest {
    pub root: PathBuf,
    pub baukit_root: Option<PathBuf>,
    /// A dump of live objects to check instead of the product's renders.
    pub resources: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct PolicyCheckReport {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
    /// What the check left out and why, such as an overlay without a baukit-app release.
    pub notes: Vec<String>,
    pub failed: bool,
}

/// Runs the cluster policies and the bundle checks over every render of the product.
///
/// # Errors
///
/// Fails when the baukit sources cannot be found, a render or the resource dump cannot be read,
/// or `kyverno apply` produces no report.
pub fn run_policy_check(
    request: &PolicyCheckRequest,
    tools: &impl Tools,
) -> Result<PolicyCheckReport> {
    let work = tempfile::tempdir().context("creating the policy check work directory")?;
    let found = if let Some(dump) = &request.resources {
        resources::profiles(dump)?
    } else {
        if !request.root.join("deploy/values.yaml").is_file() {
            return Ok(PolicyCheckReport {
                lines: vec![
                    "policy check: skipped, the product has no deploy/values.yaml".to_owned(),
                ],
                ..PolicyCheckReport::default()
            });
        }
        let chart = chart_dir(request.baukit_root.as_deref())?;
        let siblings = CheckConfig::load(&request.root)?.policy.sibling_values;
        render::profiles(&request.root, &chart, work.path(), &siblings, tools)?
    };
    let policies = embedded::write_policies(work.path())?;
    let profiles = found.profiles;
    let unit = if request.resources.is_some() {
        "namespaces"
    } else {
        "renders"
    };
    let mut report = PolicyCheckReport::default();
    if !policies.skipped.is_empty() {
        report.lines.push(format!(
            "policy check: admission alone runs {}, which read cluster state",
            policies.skipped.join(", ")
        ));
    }
    for note in found.notes {
        report.lines.push(format!("policy check: note: {note}"));
        report.notes.push(note);
    }
    for profile in &profiles {
        let files = bundle::prepare(profile, &policies, work.path())?;
        let output = tools.run("kyverno", &bundle::apply_args(&policies, &files))?;
        let findings = report::findings(&profile.name, &output, &policies.modes)?;
        for finding in findings {
            report.failed |= finding.outcome.fails();
            report.lines.push(finding.to_string());
            report.findings.push(finding);
        }
        report.lines.push(format!(
            "policy check: {} passed {} results",
            profile.name,
            report::passed(&output)?
        ));
    }
    if report.failed {
        report.lines.push("policy check: failed".to_owned());
    } else {
        report
            .lines
            .push(format!("policy check: {} {unit} pass", profiles.len()));
    }
    Ok(report)
}

fn chart_dir(baukit_root: Option<&Path>) -> Result<PathBuf> {
    let Some(root) = baukit_root else {
        bail!("pass --baukit-root or set BAUKIT_ROOT to a baukit checkout");
    };
    let chart = root.join(CHART);
    if !chart.join("Chart.yaml").is_file() {
        bail!("{} has no {CHART}/Chart.yaml", root.display());
    }
    Ok(chart)
}
