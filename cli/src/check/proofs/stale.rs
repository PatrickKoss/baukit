use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};

use super::artifacts::{Artifact, ArtifactParser};
use crate::check::walk;

const MODELS_DIR: &str = "models";
const RUST_EMITS: [&str; 3] = ["trace_event!", "protocol_event!", "TraceRecord::new("];
const TS_PACKAGE: &str = "@baukit/trace-validation";
const TS_EMIT: &str = ".emit(";
const TS_EXTENSIONS: [&str; 2] = ["ts", "tsx"];

/// The commit history the drift report reads.
pub trait History {
    /// Whether `sha` names a commit this clone holds.
    ///
    /// # Errors
    /// Returns an error when the history cannot be read.
    fn has_commit(&self, sha: &str) -> Result<bool>;

    /// One line per commit after `sha` up to `HEAD` that touched one of `paths`, newest first.
    ///
    /// # Errors
    /// Returns an error when the history cannot be read.
    fn commits_since(&self, sha: &str, paths: &[String]) -> Result<Vec<String>>;
}

/// [`History`] read with the `git` binary from the repository at `root`.
pub struct GitHistory<'a> {
    pub root: &'a Path,
}

impl GitHistory<'_> {
    fn git(&self, arguments: &[&str]) -> Result<std::process::Output> {
        Command::new("git")
            .arg("-C")
            .arg(self.root)
            .args(arguments)
            .output()
            .context("could not run git")
    }
}

impl History for GitHistory<'_> {
    fn has_commit(&self, sha: &str) -> Result<bool> {
        let object = format!("{sha}^{{commit}}");
        let output = self.git(&["rev-parse", "--verify", "--quiet", &object])?;
        Ok(output.status.success())
    }

    fn commits_since(&self, sha: &str, paths: &[String]) -> Result<Vec<String>> {
        let range = format!("{sha}..HEAD");
        let mut arguments = vec!["log", "--format=%h %s", &range, "--"];
        arguments.extend(paths.iter().map(String::as_str));
        let output = self.git(&arguments)?;
        if !output.status.success() {
            bail!(
                "git log {range} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect())
    }
}

/// Lists, per TLA+ model and SMT check, the commits since its `Synced:` sha that touched a
/// `Guards:` path or a file that emits the model's trace events. A report only: drift is never an
/// error, because most such commits leave the model true.
///
/// # Errors
/// Returns an error when the headers or the history cannot be read.
pub fn drift(root: &Path, history: &impl History) -> Result<Vec<String>> {
    let artifacts = ArtifactParser::new()?.collect(root)?;
    let mut lines = Vec::new();
    let mut drifted = 0_usize;
    for artifact in &artifacts {
        let entry = artifact_drift(root, artifact, history)?;
        if entry.len() > 1 {
            drifted += 1;
        }
        lines.extend(entry);
    }
    lines.push(format!(
        "models stale: {drifted} of {} models and SMT checks have commits since `Synced:`",
        artifacts.len()
    ));
    Ok(lines)
}

fn artifact_drift(root: &Path, artifact: &Artifact, history: &impl History) -> Result<Vec<String>> {
    let Some(sha) = &artifact.synced else {
        return Ok(vec![format!("{}: no `Synced: <sha>` line", artifact.path)]);
    };
    if !history.has_commit(sha)? {
        return Ok(vec![format!(
            "{}: Synced {sha} is not in this clone; fetch the full history to list drift",
            artifact.path
        )]);
    }
    let mut paths: BTreeSet<String> = artifact.guards.iter().cloned().collect();
    paths.extend(emitters(root, artifact)?);
    let paths: Vec<String> = paths.into_iter().collect();
    let commits = history.commits_since(sha, &paths)?;
    if commits.is_empty() {
        return Ok(vec![format!("{}: in sync with {sha}", artifact.path)]);
    }
    let mut lines = vec![format!(
        "{}: {} commits since {sha} touched {}",
        artifact.path,
        commits.len(),
        paths.join(", ")
    )];
    lines.extend(commits.into_iter().map(|commit| format!("  {commit}")));
    Ok(lines)
}

/// The files that emit trace events for the model, when it has a trace spec: a `.rs` file with
/// a trace emission that holds the literal `"<Name>"`, or a TypeScript file that imports the
/// trace package, calls `.emit(` and holds the model name as a string literal.
fn emitters(root: &Path, artifact: &Artifact) -> Result<Vec<String>> {
    let Some(model) = model_name(&artifact.path) else {
        return Ok(Vec::new());
    };
    let trace_spec = root
        .join(MODELS_DIR)
        .join(model)
        .join(format!("{model}Trace.tla"));
    if !trace_spec.is_file() {
        return Ok(Vec::new());
    }
    let quoted = format!("\"{model}\"");
    let single = format!("'{model}'");
    let mut found = Vec::new();
    for path in walk::files(root, is_source)? {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        let emits = if has_extension(&path, &["rs"]) {
            RUST_EMITS.iter().any(|call| text.contains(call)) && text.contains(&quoted)
        } else {
            text.contains(TS_PACKAGE)
                && text.contains(TS_EMIT)
                && (text.contains(&quoted) || text.contains(&single))
        };
        if emits {
            found.push(relative(root, &path));
        }
    }
    Ok(found)
}

fn model_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(MODELS_DIR)?.strip_prefix('/')?;
    let (directory, file) = rest.split_once('/')?;
    (file.strip_suffix(".tla") == Some(directory)).then_some(directory)
}

fn is_source(path: &Path) -> bool {
    has_extension(path, &["rs"]) || has_extension(path, &TS_EXTENSIONS)
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.contains(&extension))
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map_or_else(|_| PathBuf::from(path), Path::to_path_buf)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, process::Command};

    use anyhow::{Result, ensure};

    use super::{GitHistory, drift};

    fn git(root: &Path, arguments: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(arguments)
            .output()?;
        ensure!(output.status.success(), "git {arguments:?} failed");
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn write(root: &Path, path: &str, text: &str) -> Result<()> {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(fs::write(path, text)?)
    }

    fn model(synced: &str) -> String {
        format!(
            "---- MODULE Lease ----\n\\* M-01: a lease.\n\\* Guards: src/lease.rs\n\
             \\* Mutant: src/lease.rs: `a` -> `b`\n\\* Synced: {synced}\n====\n"
        )
    }

    fn commit(root: &Path, message: &str) -> Result<String> {
        git(root, &["add", "-A"])?;
        git(root, &["commit", "--quiet", "-m", message])?;
        git(root, &["rev-parse", "HEAD"])
    }

    #[test]
    fn lists_commits_on_guarded_and_emitting_files_until_synced_moves() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        git(root, &["init", "--quiet"])?;
        write(root, "src/lease.rs", "fn a() {}\n")?;
        write(root, "src/emit.rs", "fn e() {}\n")?;
        write(
            root,
            "models/Lease/LeaseTrace.tla",
            "---- MODULE LeaseTrace ----\n====\n",
        )?;
        write(root, "models/Lease/Lease.tla", &model("0000000"))?;
        let base = commit(root, "base")?;
        write(root, "models/Lease/Lease.tla", &model(&base))?;
        commit(root, "sync the model")?;
        write(root, "src/lease.rs", "fn a() { b() }\n")?;
        commit(root, "change the lease")?;
        write(
            root,
            "src/emit.rs",
            "fn e() { trace_event!(\"Lease\", \"Acquire\") }\n",
        )?;
        commit(root, "emit an event")?;
        write(root, "src/other.rs", "fn o() {}\n")?;
        commit(root, "unrelated")?;

        let history = GitHistory { root };
        let lines = drift(root, &history)?;
        let shown: Vec<&str> = lines
            .iter()
            .map(|line| {
                line.trim()
                    .split_once(' ')
                    .map_or(line.trim(), |(_, rest)| rest)
            })
            .collect();
        ensure!(
            lines[0].starts_with("models/Lease/Lease.tla: 2 commits since"),
            "{lines:?}"
        );
        ensure!(
            shown[1] == "emit an event" && shown[2] == "change the lease",
            "{lines:?}"
        );
        ensure!(lines.len() == 4, "{lines:?}");

        let head = git(root, &["rev-parse", "HEAD"])?;
        write(root, "models/Lease/Lease.tla", &model(&head))?;
        commit(root, "move Synced")?;
        let lines = drift(root, &history)?;
        ensure!(
            lines[0] == format!("models/Lease/Lease.tla: in sync with {head}"),
            "{lines:?}"
        );
        ensure!(
            lines[1] == "models stale: 0 of 1 models and SMT checks have commits since `Synced:`",
            "{lines:?}"
        );
        Ok(())
    }

    #[test]
    fn a_sha_missing_from_a_shallow_clone_is_reported_not_failed() -> Result<()> {
        let repo = tempfile::tempdir()?;
        let root = repo.path();
        git(root, &["init", "--quiet"])?;
        write(root, "src/lease.rs", "fn a() {}\n")?;
        write(root, "models/Lease/Lease.tla", &model(&"ab".repeat(20)))?;
        commit(root, "base")?;
        let lines = drift(root, &GitHistory { root })?;
        ensure!(
            lines[0]
                == format!(
                    "models/Lease/Lease.tla: Synced {} is not in this clone; fetch the full history to list drift",
                    "ab".repeat(20)
                ),
            "{lines:?}"
        );
        Ok(())
    }
}
