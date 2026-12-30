//! `baukit models verify --mutants`: plant each declared bug in a copy of the repository and
//! require that the model rejects the traces the paired test then writes.

use std::{
    fs,
    path::Path,
    process::{Command, ExitStatus},
};

use anyhow::{Context, Result, bail};

use super::{
    CollectReport,
    declaration::{CodeMutant, PairedTest},
    run_trace_script,
    scripts::{BaukitSpecs, TRACE_SCRIPT, TlcSource, Workspace},
    verify::{count, run_test, split_runs},
};
use crate::tools::{Fetch, ignore_in_git};

const TOOLS: &str = ".tools";
const NODE_MODULES: &str = "node_modules";
const TARGET_VARIABLE: &str = "CARGO_TARGET_DIR";

pub(super) fn run<F: Fetch>(
    root: &Path,
    paired: &[PairedTest],
    tlc: &TlcSource<'_, F>,
) -> Result<CollectReport> {
    let mut report = CollectReport::default();
    let mutated: Vec<(&PairedTest, &CodeMutant)> = paired
        .iter()
        .filter_map(|test| Some((test, test.mutant.as_ref()?)))
        .collect();
    if mutated.is_empty() {
        count("empty no paired test declares a mutant")?;
        report
            .lines
            .push("no paired test declares a mutant; nothing to check".to_owned());
        return Ok(report);
    }
    let work = std::path::absolute(root.join(TOOLS).join("model-mutants"))
        .context("resolve the mutant directory")?;
    let tree = work.join("tree");
    fs::create_dir_all(&work).with_context(|| format!("create {}", work.display()))?;
    ignore_in_git(&root.join(TOOLS))?;
    copy_repository(root, &tree)?;
    let workspace = Workspace::open(
        &root.join("models"),
        TRACE_SCRIPT,
        BaukitSpecs::Include,
        tlc,
    )?;
    let mut unchanged: Vec<(PairedTest, bool)> = Vec::new();
    let mut judged = 0;
    for (test, mutant) in &mutated {
        let mut test = PairedTest {
            mutant: None,
            ..(*test).clone()
        };
        test.env
            .entry(TARGET_VARIABLE.to_owned())
            .or_insert_with(|| work.join("target").display().to_string());
        let known = unchanged.iter().find(|(checked, _)| *checked == test);
        let accepted = if let Some((_, accepted)) = known {
            *accepted
        } else {
            let refusal = refusal_without_mutant(&workspace, &tree, &test)?;
            let accepted = refusal.is_none();
            if let Some(refusal) = refusal {
                report.fail(refusal);
            }
            unchanged.push((test.clone(), accepted));
            accepted
        };
        if !accepted {
            continue;
        }
        judged += 1;
        let shown = format!(
            "{}: {}: `{}` -> `{}`",
            test.model, mutant.file, mutant.old, mutant.new
        );
        match judge(&workspace, &tree, &test, mutant)? {
            Verdict::Rejected(_) => report.lines.push(format!("ok    {shown} (rejected)")),
            Verdict::Accepted => {
                report.fail(format!("SURVIVED  {shown}: the model accepts the traces"));
            }
            Verdict::Invalid(lines) => report.fail(format!(
                "ERROR  {shown}: the mutant damaged the recording, which proves nothing about the model; plant a bug that leaves every logged line complete\n{}",
                lines.join("\n")
            )),
            Verdict::NoTrace => report.fail(format!(
                "ERROR  {shown}: the paired test wrote no trace; a mutant has to compile and reach the protocol"
            )),
        }
    }
    count(&format!("checked {judged} model mutants"))?;
    fs::remove_dir_all(&tree).with_context(|| format!("remove {}", tree.display()))?;
    Ok(report)
}

/// Why the paired test cannot judge a mutant, or `None` when it passes on the unchanged code and
/// the model accepts its traces.
fn refusal_without_mutant(
    workspace: &Workspace,
    tree: &Path,
    test: &PairedTest,
) -> Result<Option<String>> {
    let (status, verdict) = check_traces(workspace, tree, test)?;
    let refused = |verdict: &str, lines: &[String]| {
        format!(
            "ERROR  {}: the traces of `{}` are {verdict} without a mutant, so its mutants were not judged\n{}",
            test.model,
            test.shown(),
            lines.join("\n")
        )
    };
    Ok(match verdict {
        Verdict::Accepted if status.success() => None,
        Verdict::Accepted => Some(format!(
            "ERROR  {}: `{}` fails without a mutant and ended with {status}, so its mutants were not judged. Its output above has the reason",
            test.model,
            test.shown()
        )),
        Verdict::Rejected(lines) => Some(refused("rejected", &lines)),
        Verdict::Invalid(lines) => Some(refused("invalid", &lines)),
        Verdict::NoTrace => Some(format!(
            "ERROR  {}: `{}` writes no trace without a mutant and ended with {status}, so its mutants were not judged. Its output above has the reason, for example packages that are not installed",
            test.model,
            test.shown()
        )),
    })
}

enum Verdict {
    Accepted,
    Rejected(Vec<String>),
    Invalid(Vec<String>),
    NoTrace,
}

fn judge(
    workspace: &Workspace,
    tree: &Path,
    test: &PairedTest,
    mutant: &CodeMutant,
) -> Result<Verdict> {
    let file = tree.join(&mutant.file);
    let original =
        fs::read_to_string(&file).with_context(|| format!("read the mutant's {}", mutant.file))?;
    let found = original.matches(&mutant.old).count();
    if found != 1 {
        bail!(
            "{}: the mutant's old text `{}` occurs {found} times, not once",
            mutant.file,
            mutant.old
        );
    }
    fs::write(&file, original.replacen(&mutant.old, &mutant.new, 1))
        .with_context(|| format!("write {}", file.display()))?;
    let (_, verdict) = check_traces(workspace, tree, test)?;
    fs::write(&file, original).with_context(|| format!("restore {}", file.display()))?;
    Ok(verdict)
}

fn check_traces(
    workspace: &Workspace,
    tree: &Path,
    test: &PairedTest,
) -> Result<(ExitStatus, Verdict)> {
    let scratch = tempfile::tempdir().context("create a trace directory")?;
    let traces = scratch.path().join("traces");
    let parts = scratch.path().join("parts");
    let status = run_test(tree, test, &traces)?;
    if split_runs(workspace, test, &traces, &parts)?.lines == 0 {
        return Ok((status, Verdict::NoTrace));
    }
    let check = run_trace_script(workspace, &[parts.join(&test.model)])?;
    let verdict = if check.failed {
        refusal(&test.model, check.lines)?
    } else {
        Verdict::Accepted
    };
    Ok((status, verdict))
}

/// The verdict of a check that failed. One invalid part outweighs the rejected ones: a damaged
/// line can be missing from another part, which the model then rejects without a fault in the code.
fn refusal(model: &str, lines: Vec<String>) -> Result<Verdict> {
    let verdicts: Vec<&str> = lines
        .iter()
        .filter(|line| line.starts_with("FAIL"))
        .map(|line| line.split_once(": expected accepted, got "))
        .map(|split| split.map_or("", |(_, verdict)| verdict))
        .collect();
    let invalid = |verdict: &&str| verdict.starts_with("invalid at line ");
    let rejected = |verdict: &&str| verdict.starts_with("rejected at line ");
    if verdicts.is_empty() || !verdicts.iter().all(|got| invalid(got) || rejected(got)) {
        bail!("{model}: no verdict on the traces: {}", lines.join("\n"));
    }
    if verdicts.iter().any(invalid) {
        return Ok(Verdict::Invalid(lines));
    }
    Ok(Verdict::Rejected(lines))
}

/// Copies the files git knows, tracked or not yet, and links the installed `node_modules`.
fn copy_repository(root: &Path, tree: &Path) -> Result<()> {
    if tree.exists() {
        fs::remove_dir_all(tree).with_context(|| format!("empty {}", tree.display()))?;
    }
    let listing = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .context("could not list the repository's files with git")?;
    if !listing.status.success() {
        bail!(
            "could not list the repository's files with git: {}",
            String::from_utf8_lossy(&listing.stderr).trim()
        );
    }
    for name in String::from_utf8_lossy(&listing.stdout)
        .split('\0')
        .filter(|name| !name.is_empty())
    {
        let (from, to) = (root.join(name), tree.join(name));
        if !from.is_file() {
            continue;
        }
        let parent = to.parent().unwrap_or(tree);
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        fs::copy(&from, &to).with_context(|| format!("copy {name}"))?;
        if from.file_name().is_some_and(|name| name == "package.json") {
            link_modules(
                &from.with_file_name(NODE_MODULES),
                &parent.join(NODE_MODULES),
            )?;
        }
    }
    Ok(())
}

fn link_modules(installed: &Path, link: &Path) -> Result<()> {
    if !installed.is_dir() {
        return Ok(());
    }
    let installed = std::path::absolute(installed)
        .with_context(|| format!("resolve {}", installed.display()))?;
    symlink(&installed, link).with_context(|| format!("link {}", link.display()))
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}
