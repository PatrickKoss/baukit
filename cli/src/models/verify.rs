//! `baukit models verify`: run the paired tests a product declares and check that the traces its
//! code writes are behaviors of the models.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

use anyhow::{Context, Result, bail};

use super::{
    CollectReport, TraceLine, check_golden,
    coverage::unseen_events,
    declaration::{DECLARATION, Declaration, PairedTest, RunUnit},
    merge::find_traces,
    mutants, projection, run_trace_script,
    scripts::{BaukitSpecs, TRACE_SCRIPT, TlcSource, Workspace, golden_names, model_names},
    split, write_part,
};
use crate::{
    check::{CheckOptions, CheckRequest, run_check},
    tools::Fetch,
};

const TRACE_DIR_VARIABLE: &str = "BAUKIT_TRACE_DIR";
const COUNTS_VARIABLE: &str = "BAUKIT_GATE_COUNTS";
const NAME_RULE: &str = "model-traces";

/// Inputs of one verify run.
#[derive(Clone, Debug)]
pub struct VerifyRequest {
    /// The repository root; the models are in its `models/`.
    pub root: PathBuf,
    /// Plants each declared mutant in a copy of the repository instead of checking the code as is.
    pub mutants: bool,
}

/// Runs the event name check, the paired tests, the trace check of what they wrote and the golden
/// traces. Without a trace spec, golden traces and a `models/verify.toml` it does nothing.
///
/// # Errors
///
/// Returns an error when `verify.toml` does not parse, a test command cannot start, a trace line
/// lacks a merge field or TLC cannot run. A failed test, a missing trace and a rejected trace are
/// findings in the report.
pub fn verify<F: Fetch>(request: &VerifyRequest, tlc: &TlcSource<'_, F>) -> Result<CollectReport> {
    let models = request.root.join("models");
    let traced = traced_models(&models)?;
    let declaration = Declaration::read(&models)?;
    if traced.is_empty() && declaration.paired.is_empty() && golden_names(&models)?.is_empty() {
        count("empty no model under models/ has a trace spec")?;
        return Ok(passed(format!(
            "no trace spec and no golden traces under {}; nothing to check",
            models.display()
        )));
    }
    if request.mutants {
        return mutants::run(&request.root, &declaration.paired, tlc);
    }
    let names = check_event_names(&request.root)?;
    let mut paired = CollectReport::default();
    for model in unpaired(&traced, &declaration.paired) {
        paired.fail(format!(
            "{model}: models/{DECLARATION} declares no paired test, so no test checks that the code follows the model"
        ));
    }
    paired.append(check_fresh(&request.root, &declaration.paired, tlc)?);
    let golden = check_golden(&models, tlc)?;
    Ok(with_verdicts([
        ("event names", names),
        ("paired traces", paired),
        ("golden traces", golden),
    ]))
}

/// The lines of every part, then one verdict line per part.
fn with_verdicts(parts: [(&str, CollectReport); 3]) -> CollectReport {
    let mut report = CollectReport::default();
    let mut verdicts = Vec::new();
    for (part, checked) in parts {
        let verdict = if checked.failed { "failed" } else { "ok" };
        verdicts.push(format!("{part}: {verdict}"));
        report.append(checked);
    }
    report.lines.extend(verdicts);
    report
}

fn check_fresh<F: Fetch>(
    root: &Path,
    paired: &[PairedTest],
    tlc: &TlcSource<'_, F>,
) -> Result<CollectReport> {
    let scratch = tempfile::tempdir().context("create a trace directory")?;
    let mut report = CollectReport::default();
    if paired.is_empty() {
        return Ok(report);
    }
    let workspace = Workspace::open(
        &root.join("models"),
        TRACE_SCRIPT,
        BaukitSpecs::Include,
        tlc,
    )?;
    let mut seen: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (index, test) in paired.iter().enumerate() {
        let traces = scratch.path().join(format!("{index}-traces"));
        if !run_test(root, test, &traces)?.success() {
            report.fail(format!("{}: `{}` failed", test.model, test.shown()));
        }
        let parts = scratch.path().join(format!("{index}-parts"));
        let written = split_runs(&workspace, test, &traces, &parts)?;
        count(&format!("checked {} trace lines", written.lines))?;
        if written.lines == 0 {
            report.fail(format!(
                "{}: `{}` wrote no {} line under ${TRACE_DIR_VARIABLE}",
                test.model,
                test.shown(),
                test.model
            ));
            continue;
        }
        report.lines.push(format!(
            "{}: {} lines in {} traces from `{}`",
            test.model,
            written.lines,
            written.parts,
            test.shown()
        ));
        seen.entry(&test.model).or_default().extend(written.events);
        report.append(run_trace_script(&workspace, &[parts.join(&test.model)])?);
    }
    for (model, events) in seen {
        report
            .lines
            .extend(unseen(workspace.models(), model, &events)?);
    }
    Ok(report)
}

/// Runs the paired test with an empty trace directory.
pub(super) fn run_test(root: &Path, test: &PairedTest, traces: &Path) -> Result<ExitStatus> {
    fs::create_dir_all(traces).with_context(|| format!("create {}", traces.display()))?;
    let Some((program, arguments)) = test.command.split_first() else {
        bail!("the paired test of {} has no command", test.model);
    };
    Command::new(program)
        .args(arguments)
        .current_dir(root)
        .envs(&test.env)
        .env(TRACE_DIR_VARIABLE, traces)
        .env_remove(COUNTS_VARIABLE)
        .status()
        .with_context(|| format!("could not run `{}`", test.shown()))
}

/// What one paired test wrote for its model.
#[derive(Default)]
pub(super) struct Written {
    pub lines: usize,
    pub parts: usize,
    pub events: BTreeSet<String>,
}

/// Splits each run the test wrote per entity into `<out>/<Model>/<run>.<entity>.ndjson`.
pub(super) fn split_runs(
    workspace: &Workspace,
    test: &PairedTest,
    traces: &Path,
    out: &Path,
) -> Result<Written> {
    let key = projection(workspace.models(), &test.model)?;
    let mut written = Written::default();
    for (run, (_, mut lines)) in runs(traces, test.runs)?.into_iter().enumerate() {
        lines.retain(|line| line.model == test.model);
        if lines.is_empty() {
            continue;
        }
        written.lines += lines.len();
        written
            .events
            .extend(lines.iter().filter_map(TraceLine::event));
        for (entity, part) in split(&lines, key.as_ref()) {
            let file = out.join(&test.model).join(format!("{run}.{entity}.ndjson"));
            write_part(&file, &part)?;
            written.parts += 1;
        }
    }
    Ok(written)
}

/// The lines of every run in merge order, by the file or directory that holds the run.
fn runs(traces: &Path, unit: RunUnit) -> Result<BTreeMap<PathBuf, Vec<TraceLine>>> {
    let mut files = Vec::new();
    find_traces(traces, Path::new(""), &mut files)?;
    let units: BTreeSet<PathBuf> = files
        .into_iter()
        .filter_map(|file| match unit {
            RunUnit::File => Some(file),
            RunUnit::Directory => file.parent().map(Path::to_path_buf),
        })
        .collect();
    units
        .into_iter()
        .map(|unit| {
            let lines = super::merge::merge_unit(&unit)?;
            Ok((unit, lines))
        })
        .collect()
}

/// A note with the events of the trace spec that no paired test wrote.
fn unseen(models: &Path, model: &str, seen: &BTreeSet<String>) -> Result<Option<String>> {
    if !models
        .join(model)
        .join(format!("{model}Trace.tla"))
        .is_file()
    {
        return Ok(None);
    }
    let missing = unseen_events(models, model, seen)?;
    Ok((!missing.is_empty()).then(|| {
        format!(
            "{model}: no paired test wrote the events {}",
            missing.join(", ")
        )
    }))
}

fn check_event_names(root: &Path) -> Result<CollectReport> {
    let report = run_check(&CheckRequest {
        root: root.to_path_buf(),
        rules: vec![NAME_RULE.to_owned()],
        options: CheckOptions::default(),
    })?;
    let rule_ok = format!("{NAME_RULE}: ok");
    let mut lines = report.lines;
    lines.retain(|line| *line != rule_ok);
    Ok(CollectReport {
        lines,
        failed: report.failed,
    })
}

/// The models with a `<Name>Trace.tla`.
pub(super) fn traced_models(models: &Path) -> Result<Vec<String>> {
    let mut names = model_names(models)?;
    names.retain(|name| models.join(name).join(format!("{name}Trace.tla")).is_file());
    Ok(names)
}

fn unpaired<'a>(traced: &'a [String], paired: &[PairedTest]) -> Vec<&'a str> {
    traced
        .iter()
        .filter(|name| paired.iter().all(|test| test.model != **name))
        .map(String::as_str)
        .collect()
}

fn passed(line: String) -> CollectReport {
    CollectReport {
        lines: vec![line],
        failed: false,
    }
}

/// Tells the gate what the step checked. Outside a gate step it does nothing.
pub(super) fn count(record: &str) -> Result<()> {
    let Some(path) = env::var_os(COUNTS_VARIABLE).filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let path = PathBuf::from(path);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    writeln!(file, "{record}").with_context(|| format!("write {}", path.display()))
}
