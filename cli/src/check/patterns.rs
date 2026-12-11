use std::{path::Path, process::Command};

use anyhow::{Context, Result, bail, ensure};
use include_dir::{Dir, include_dir};
use serde::Deserialize;

use super::{
    CONFIG_FILE, CheckContext, Finding, Rule,
    comments::SuppressionKind,
    relative,
    suppressions::{missing_reason, scan_tree},
    walk,
};

const NAME: &str = "patterns";
const AST_GREP: &str = "ast-grep";
const AST_GREP_VERSION: &str = "0.51.1";
const SCANNED_EXTENSIONS: [&str; 5] = ["rs", "ts", "tsx", "mts", "cts"];
const FILES_PER_SCAN: usize = 400;
/// The rule that `[patterns] adapter-crates` in `baukit-check.toml` exempts crates from.
const AMBIENT_RULE_ID: &str = "rust-ambient-time-rng";
const BACKEND_CRATES: &str = "backend/crates";
/// The general pattern rules; the `ob-` rules belong to `baukit check operability`.
const PATTERN_RULE_IDS: &str = "^(rust|ts)-";
static RULES: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../lint/ast-grep");

pub struct Patterns;

impl Rule for Patterns {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let mut findings = unknown_adapter_crates(context);
        findings.extend(ast_grep_findings(context, NAME, PATTERN_RULE_IDS)?);
        findings.extend(
            scan_tree(context.root)?
                .iter()
                .filter(|(_, suppression)| {
                    suppression.kind == SuppressionKind::AstGrepIgnore && suppression.missing_reason
                })
                .map(|(path, suppression)| Finding {
                    rule: NAME,
                    ..missing_reason(path, suppression)
                }),
        );
        Ok(findings)
    }
}

fn unknown_adapter_crates(context: &CheckContext<'_>) -> Vec<Finding> {
    context
        .config
        .patterns
        .adapter_crates
        .iter()
        .filter(|name| {
            name.is_empty()
                || name.contains('/')
                || !context.root.join(BACKEND_CRATES).join(name).is_dir()
        })
        .map(|name| {
            Finding::error(
                NAME,
                CONFIG_FILE,
                format!(
                    "[patterns] adapter-crates names `{name}`, but {BACKEND_CRATES}/{name} is not a crate directory"
                ),
            )
        })
        .collect()
}

fn is_declared_adapter(context: &CheckContext<'_>, found: &Match) -> bool {
    found.rule_id == AMBIENT_RULE_ID
        && context.config.patterns.adapter_crates.iter().any(|name| {
            found
                .file
                .strip_prefix(BACKEND_CRATES)
                .and_then(|rest| rest.strip_prefix('/'))
                .and_then(|rest| rest.strip_prefix(name.as_str()))
                .is_some_and(|rest| rest.starts_with('/'))
        })
}

/// Runs the embedded ast-grep rules whose id matches `rule_ids` (a regex) and reports them under
/// `rule`: `error` matches fail, the rest print as notes with `--verbose`.
pub(super) fn ast_grep_findings(
    context: &CheckContext<'_>,
    rule: &'static str,
    rule_ids: &str,
) -> Result<Vec<Finding>> {
    ensure_version()?;
    let rules = tempfile::tempdir().context("failed to create a temp dir for ast-grep rules")?;
    RULES
        .extract(rules.path())
        .context("failed to write the embedded ast-grep rules")?;
    let scan_config = ScanConfig {
        config: &rules.path().join("sgconfig.yml"),
        rule_ids,
    };
    let mut findings = Vec::new();
    for found in scan(context.root, &scan_config)? {
        if is_declared_adapter(context, &found) {
            continue;
        }
        let is_error = found.severity == "error";
        if !is_error && !context.options.verbose {
            continue;
        }
        let message = format!("{}: {}", found.rule_id, found.message);
        let finding = if is_error {
            Finding::error(rule, found.file, message)
        } else {
            Finding::note(rule, found.file, message)
        };
        findings.push(finding.at_line(found.range.start.line + 1));
    }
    Ok(findings)
}

fn ensure_version() -> Result<()> {
    let output = Command::new(AST_GREP)
        .arg("--version")
        .output()
        .with_context(|| {
            format!("`{AST_GREP}` not found; install ast-grep {AST_GREP_VERSION} (`mise install` or `cargo install ast-grep --locked --version {AST_GREP_VERSION}`)")
        })?;
    let version = String::from_utf8_lossy(&output.stdout);
    let version = version.trim();
    ensure!(
        version.rsplit(' ').next() == Some(AST_GREP_VERSION),
        "`{AST_GREP} --version` printed `{version}`; baukit check needs ast-grep {AST_GREP_VERSION}"
    );
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Match {
    file: String,
    rule_id: String,
    severity: String,
    message: String,
    range: Range,
}

#[derive(Debug, Deserialize)]
struct Range {
    start: Position,
}

#[derive(Debug, Deserialize)]
struct Position {
    line: usize,
}

struct ScanConfig<'a> {
    config: &'a Path,
    rule_ids: &'a str,
}

fn scan(root: &Path, config: &ScanConfig<'_>) -> Result<Vec<Match>> {
    let files: Vec<String> = walk::files(root, |path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| SCANNED_EXTENSIONS.contains(&ext))
    })?
    .iter()
    .map(|path| relative(root, path))
    .collect();
    let mut matches = Vec::new();
    for chunk in files.chunks(FILES_PER_SCAN) {
        matches.extend(scan_files(root, config, chunk)?);
    }
    matches.sort_by(|left, right| {
        (&left.file, left.range.start.line).cmp(&(&right.file, right.range.start.line))
    });
    Ok(matches)
}

/// Scans the listed files. Naming them explicitly makes ast-grep check files that a
/// `.gitignore` would hide but git still tracks.
fn scan_files(root: &Path, config: &ScanConfig<'_>, files: &[String]) -> Result<Vec<Match>> {
    let output = Command::new(AST_GREP)
        .current_dir(root)
        .arg("scan")
        .arg("--config")
        .arg(config.config)
        .arg("--filter")
        .arg(config.rule_ids)
        .arg("--json=stream")
        .args(files)
        .output()
        .with_context(|| format!("failed to run `{AST_GREP} scan`"))?;
    if !output.status.success() && output.stdout.is_empty() {
        bail!(
            "`{AST_GREP} scan` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8(output.stdout).context("ast-grep printed non-UTF-8 output")?;
    let mut matches = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .with_context(|| format!("unexpected ast-grep output: {line}"))
        })
        .collect::<Result<Vec<Match>>>()?;
    for found in &mut matches {
        found.file = found.file.trim_start_matches("./").to_owned();
    }
    Ok(matches)
}
