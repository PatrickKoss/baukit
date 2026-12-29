//! `baukit policy check`: renders `baukit-app` with the product's values, builds its overlays, then
//! runs the embedded cluster policies and the cross-resource bundle checks with `kyverno apply`.

mod bundle;
mod embedded;
mod overlay;
mod render;
mod report;
mod resources;
mod scope;
mod secrets;
mod tools;
mod values;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::check::CheckConfig;
pub use report::{Finding, Outcome};
pub use tools::{ProcessTools, TimeLimitedTools, ToolOutput, Tools};
pub(crate) use {
    bundle::plural_of,
    overlay::{OVERLAYS, RenderedOverlay},
    render::{RELEASE_DIGEST, documents},
    resources::unwrap_list,
    scope::{in_namespace, kind_of, name_of, namespace_of},
    secrets::redact,
    tools::stdout_of,
    values::VALUES,
};

const CHART: &str = "deploy/chart/baukit-app";

pub(crate) const NO_DEPLOYMENT: &str = "no deploy/values.yaml and no overlay under deploy/gitops";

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
    /// What the check left out and why, such as the objects of another chart.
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
        if !has_deployment(&request.root)? {
            return Ok(PolicyCheckReport {
                lines: vec![format!(
                    "policy check: skipped, the product has {NO_DEPLOYMENT}"
                )],
                ..PolicyCheckReport::default()
            });
        }
        let chart = chart_dir(request.baukit_root.as_deref())?;
        let config = CheckConfig::load(&request.root)?.policy;
        let context = overlay::OverlayContext {
            tools,
            root: &request.root,
            chart: &chart,
            work: work.path(),
            siblings: &config.sibling_values,
            non_tenants: &config.non_tenant_namespaces,
        };
        render::profiles(&context)?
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
        let output = tools.run("kyverno", &bundle::apply_args(&policies, profile, &files))?;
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

/// Renders the overlays under `deploy/gitops`, or only the one named `only`.
///
/// # Errors
///
/// Fails when the baukit sources cannot be found or an overlay does not render.
pub(crate) fn rendered_overlays(
    root: &Path,
    baukit_root: Option<&Path>,
    only: Option<&str>,
    tools: &impl Tools,
) -> Result<Vec<RenderedOverlay>> {
    let work = tempfile::tempdir().context("creating the render work directory")?;
    let config = CheckConfig::load(root)?.policy;
    let context = overlay::OverlayContext {
        tools,
        root,
        chart: &chart_dir(baukit_root)?,
        work: work.path(),
        siblings: &config.sibling_values,
        non_tenants: &config.non_tenant_namespaces,
    };
    overlay::rendered(&context, only)
}

/// Whether the product deploys something the check can read.
pub(crate) fn has_deployment(root: &Path) -> Result<bool> {
    Ok(root.join(VALUES).is_file() || overlay::any(root)?)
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
