mod agent_docs;
mod architecture;
mod bulk;
mod bulk_eslint;
mod bulk_gitleaks;
mod bulk_golangci;
mod bulk_ruff;
mod comments;
mod compliance;
mod config;
mod continuity;
mod data_inventory;
mod docs;
mod exceptions;
pub(crate) use exceptions::{Place, Problem};
mod file_size;
mod flags;
mod fuzz_lockfile;
mod hash_comments;
mod job_write_fence;
mod lints;
mod localization;
mod login_theme;
mod maintenance;
mod markup_comments;
mod models;
pub(crate) use models::{ModelTarget, TRACE_COVERAGE as MODEL_TRACE_COVERAGE, trace_spec_events};
mod mutants;
mod observability;
mod operability;
mod overflow;
mod patterns;
mod policy;
mod portable_paths;
mod proofs;
mod protocols;
mod replay_redaction;
mod runbooks;
pub(crate) mod rust_tokens;
mod security;
mod security_txt;
mod snapshots;
mod suppressions;
mod template_files;
mod test_programs;
mod trace_build;
mod unused_noqa;
mod walk;
mod web_image_inputs;

use std::{
    fmt,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

pub use config::{CONFIG_FILE, CheckConfig};
pub use proofs::{GitHistory, History, model_drift};
pub(crate) use template_files::{
    MANIFEST_PATH as TEMPLATE_FILES_MANIFEST, render_manifest, sha256_hex,
};

/// A rule violation, or a note that does not fail the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub path: Option<String>,
    pub line: Option<usize>,
    pub message: String,
    pub severity: Severity,
    /// The finding is about a waiver that accepts nothing.
    pub unused_waiver: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Note,
}

impl Finding {
    fn error(rule: &'static str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            rule,
            path: Some(path.into()),
            line: None,
            message: message.into(),
            severity: Severity::Error,
            unused_waiver: false,
        }
    }

    fn note(rule: &'static str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Note,
            ..Self::error(rule, path, message)
        }
    }

    #[must_use]
    fn about_unused_waiver(mut self) -> Self {
        self.unused_waiver = true;
        self
    }

    #[must_use]
    fn at_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: ", self.rule)?;
        if let Some(path) = &self.path {
            write!(formatter, "{path}")?;
            if let Some(line) = self.line {
                write!(formatter, ":{line}")?;
            }
            write!(formatter, ": ")?;
        }
        if self.severity == Severity::Note {
            write!(formatter, "note: ")?;
        }
        write!(formatter, "{}", self.message)
    }
}

/// Flags that change what a rule does beyond reporting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckOptions {
    pub verbose: bool,
    pub fix: bool,
    pub update: bool,
}

pub struct CheckContext<'a> {
    pub root: &'a Path,
    pub config: &'a CheckConfig,
    pub options: CheckOptions,
}

trait Rule {
    fn name(&self) -> &'static str;
    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>>;

    /// One line that counts the exceptions the settings hold for this rule. `unused_waivers` of its
    /// waivers accept nothing.
    fn exceptions(&self, _config: &CheckConfig, _unused_waivers: usize) -> Option<String> {
        None
    }
}

fn all_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(lints::Lints),
        Box::new(localization::Localization),
        Box::new(file_size::FileSize),
        Box::new(portable_paths::PortablePaths),
        Box::new(suppressions::Suppressions),
        Box::new(patterns::Patterns),
        Box::new(operability::Operability),
        Box::new(agent_docs::AgentDocs),
        Box::new(docs::Docs),
        Box::new(observability::Observability),
        Box::new(template_files::TemplateFiles),
        Box::new(fuzz_lockfile::FuzzLockfile),
        Box::new(security::Security),
        Box::new(security_txt::SecurityTxt),
        Box::new(policy::Policy),
        Box::new(compliance::Compliance),
        Box::new(data_inventory::DataInventory),
        Box::new(maintenance::Maintenance),
        Box::new(replay_redaction::ReplayRedaction),
        Box::new(continuity::Continuity),
        Box::new(trace_build::TraceBuild),
        Box::new(models::ModelTraces),
        Box::new(proofs::Proofs),
        Box::new(protocols::Protocols),
        Box::new(overflow::Overflow),
        Box::new(login_theme::LoginTheme),
        Box::new(runbooks::Runbooks),
        Box::new(architecture::Architecture),
        Box::new(flags::Flags),
        Box::new(mutants::Mutants),
        Box::new(snapshots::Snapshots),
        Box::new(test_programs::TestPrograms),
        Box::new(web_image_inputs::WebImageInputs),
        Box::new(job_write_fence::JobWriteFence),
    ]
}

/// Names of every rule, in run order.
#[must_use]
pub fn rule_names() -> Vec<&'static str> {
    all_rules().iter().map(|rule| rule.name()).collect()
}

pub struct CheckRequest {
    pub root: PathBuf,
    pub rules: Vec<String>,
    pub options: CheckOptions,
}

#[derive(Debug, Default)]
pub struct CheckReport {
    pub lines: Vec<String>,
    pub failed: bool,
}

/// Runs the selected rules (all when none are named) over `request.root`.
///
/// # Errors
///
/// Returns an error for an unknown rule, an unreadable or invalid `baukit-check.toml`, or a
/// rule that cannot run, such as a missing or mismatched ast-grep.
pub fn run_check(request: &CheckRequest) -> Result<CheckReport> {
    let rules = select_rules(&request.rules)?;
    let config = CheckConfig::load(&request.root)?;
    let context = CheckContext {
        root: &request.root,
        config: &config,
        options: request.options,
    };
    run_rules(&rules, &context)
}

fn run_rules(rules: &[Box<dyn Rule>], context: &CheckContext<'_>) -> Result<CheckReport> {
    let mut report = CheckReport::default();
    let mut summaries = Vec::new();
    let mut exceptions = Vec::new();
    for rule in rules {
        let findings = rule.run(context)?;
        let errors = findings
            .iter()
            .filter(|finding| finding.severity == Severity::Error)
            .count();
        report
            .lines
            .extend(findings.iter().map(ToString::to_string));
        report.failed |= errors > 0;
        summaries.push(summary_line(rule.name(), errors));
        let unused_waivers = findings
            .iter()
            .filter(|finding| finding.unused_waiver)
            .count();
        exceptions.extend(rule.exceptions(context.config, unused_waivers));
    }
    report.lines.extend(summaries);
    report.lines.extend(exceptions);
    Ok(report)
}

fn summary_line(rule: &str, errors: usize) -> String {
    match errors {
        0 => format!("{rule}: ok"),
        1 => format!("{rule}: 1 finding"),
        count => format!("{rule}: {count} findings"),
    }
}

fn select_rules(names: &[String]) -> Result<Vec<Box<dyn Rule>>> {
    let rules = all_rules();
    if names.is_empty() {
        return Ok(rules);
    }
    if let Some(unknown) = names
        .iter()
        .find(|name| !rules.iter().any(|rule| rule.name() == name.as_str()))
    {
        bail!(
            "unknown rule `{unknown}`; known rules: {}",
            rule_names().join(", ")
        );
    }
    Ok(rules
        .into_iter()
        .filter(|rule| names.iter().any(|name| name == rule.name()))
        .collect())
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
