//! `baukit models coverage`: every model, and every event its trace spec maps, occurs in the
//! traces a test run wrote.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::{
    CollectReport, TraceLine,
    merge::merge_dir,
    scripts::model_names,
    verify::{count, traced_models},
};
use crate::check::{
    CheckConfig, MODEL_TRACE_COVERAGE, ModelTarget, Place, Problem, Severity, trace_spec_events,
};

const MODELS_DIR: &str = "models";

/// Inputs of one coverage run.
#[derive(Clone, Debug)]
pub struct CoverageRequest {
    /// The repository root, with `models/` and `baukit-check.toml`.
    pub root: PathBuf,
    /// Directory the test run wrote its NDJSON trace files into.
    pub traces: PathBuf,
}

/// Reports the models without a line under `request.traces` and the events without one.
///
/// # Errors
///
/// Returns an error when `baukit-check.toml` is invalid, or a trace file or trace spec cannot be
/// read.
pub fn coverage(request: &CoverageRequest) -> Result<CollectReport> {
    let settings = CheckConfig::load(&request.root)?.models;
    let models = request.root.join(MODELS_DIR);
    let names = model_names(&models)?;
    let traced = traced_models(&models)?;
    let seen = events_by_model(&request.traces)?;
    let mut problems = Vec::new();
    let mut events = 0;
    for name in &names {
        if !traced.contains(name) {
            problems.push(problem(
                ModelTarget::model(name),
                &format!("{name}.tla"),
                "has no trace spec, so no trace shows that the code follows it",
            ));
            continue;
        }
        let spec = format!("{name}Trace.tla");
        let Some(written) = seen.get(name) else {
            problems.push(problem(
                ModelTarget::model(name),
                &spec,
                "no test wrote a trace line of it",
            ));
            continue;
        };
        events += written.len();
        problems.extend(
            unseen_events(&models, name, written)?
                .into_iter()
                .map(|event| {
                    problem(
                        ModelTarget::event(name, event),
                        &spec,
                        "no test wrote a trace line with this event",
                    )
                }),
        );
    }
    count(&format!("checked {events} trace events"))?;
    let findings = settings.findings_of(&[MODEL_TRACE_COVERAGE], problems);
    let failed = findings
        .iter()
        .any(|finding| finding.severity == Severity::Error);
    let mut lines: Vec<String> = findings.iter().map(ToString::to_string).collect();
    if !failed {
        lines.push(format!(
            "models: ok, {} models and {events} events in {}",
            names.len(),
            request.traces.display()
        ));
    }
    let unused_waivers = findings
        .iter()
        .filter(|finding| finding.unused_waiver)
        .count();
    lines.extend(settings.summary(unused_waivers));
    Ok(CollectReport { lines, failed })
}

fn problem(target: ModelTarget, file: &str, message: &str) -> Problem<ModelTarget> {
    let place = Place::file(format!("{MODELS_DIR}/{}/{file}", target.model));
    Problem::new(MODEL_TRACE_COVERAGE, target, place, message)
}

fn events_by_model(traces: &Path) -> Result<BTreeMap<String, BTreeSet<String>>> {
    Ok(merge_dir(traces, Path::new(""))?
        .into_iter()
        .map(|(model, lines)| (model, lines.iter().filter_map(TraceLine::event).collect()))
        .collect())
}

/// The events the trace spec of `model` maps that are not in `seen`.
pub(super) fn unseen_events(
    models: &Path,
    model: &str,
    seen: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let path = models.join(model).join(format!("{model}Trace.tla"));
    let spec = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    Ok(trace_spec_events(&spec)
        .into_iter()
        .filter(|event| !seen.contains(event))
        .collect())
}
