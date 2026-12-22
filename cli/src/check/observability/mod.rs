mod dashboards;
mod promql;
mod sources;
mod tokens;
mod usage;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::{
    CheckContext, Finding, Rule,
    config::{ObservabilityConfig, ObservabilityPack},
    relative,
};
use promql::{CATALOG_METRICS, Patterns, allowed_metric_names};
use sources::{
    EmittedMetric, MetricKind, SourceProblem, SourceScan, naming_problems, parse_metric_list,
    scan_directories,
};
use usage::Usage;

const NAME: &str = "observability";
const DASHBOARD_EXTENSIONS: &[&str] = &["json"];
const BUCKET_SUFFIX: &str = "_bucket";
const RULE_EXTENSIONS: &[&str] = &["yml", "yaml"];

pub struct Observability;

fn without_buckets(histogram: &str) -> String {
    format!(
        "histogram `{histogram}` has no buckets, so Prometheus gets a summary without `{histogram}{BUCKET_SUFFIX}`; pass its buckets to `TelemetryBuilder::histogram_buckets`"
    )
}

impl Rule for Observability {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(config) = &context.config.observability else {
            return unconfigured_findings(context.root);
        };
        let scan = scan_sources(context.root, config)?;
        let unbucketed = scan.unbucketed_histograms();
        let (mut findings, mut usage) =
            Check::new(context.root, config, &scan.metrics, &unbucketed, true)?.run()?;
        let no_metrics = BTreeMap::new();
        for pack in &config.packs {
            let pack_config = pack_config(pack, config);
            let (pack_findings, pack_usage) = Check::new(
                context.root,
                &pack_config,
                &no_metrics,
                &unbucketed,
                pack.catalog,
            )?
            .run()?;
            findings.extend(pack_findings);
            usage.merge(pack_usage);
        }
        findings.extend(source_findings(context.root, config, &scan));
        findings.extend(unused_metric_findings(&scan.metrics, &usage));
        Ok(findings)
    }
}

/// Without an [observability] table a repository may not emit metrics.
fn unconfigured_findings(root: &Path) -> Result<Vec<Finding>> {
    let scan = scan_directories(root, &[root])?;
    let mut findings: Vec<Finding> = scan.problems.iter().map(problem_finding).collect();
    if let Some(metric) = scan.metrics.values().next() {
        findings.push(
            Finding::error(
                NAME,
                metric.path.as_str(),
                format!(
                    "the repository emits metrics, but {} has no [observability] table that names its dashboards and alerts",
                    super::CONFIG_FILE
                ),
            )
            .at_line(metric.line),
        );
    }
    if findings.is_empty() {
        findings.push(Finding::note(
            NAME,
            super::CONFIG_FILE,
            "not configured; add an [observability] table to check dashboards and rules",
        ));
    }
    Ok(findings)
}

fn problem_finding(problem: &SourceProblem) -> Finding {
    Finding::error(NAME, problem.path.as_str(), problem.message.as_str()).at_line(problem.line)
}

/// Metrics that the configured `sources` emit, or the whole repository when none are configured.
/// Missing sources are skipped here; `source_findings` reports them.
fn scan_sources(root: &Path, config: &ObservabilityConfig) -> Result<SourceScan> {
    if config.sources.is_empty() {
        return scan_directories(root, &[root]);
    }
    let directories: Vec<PathBuf> = config
        .sources
        .iter()
        .map(|entry| root.join(entry))
        .collect();
    scan_directories(root, &directories)
}

fn source_findings(root: &Path, config: &ObservabilityConfig, scan: &SourceScan) -> Vec<Finding> {
    let missing = config
        .sources
        .iter()
        .filter(|entry| !root.join(entry).is_dir())
        .map(|entry| {
            Finding::error(
                NAME,
                entry.as_str(),
                "configured in [observability] but is no directory",
            )
        });
    let unresolved = scan.problems.iter().map(problem_finding);
    let prefix = config.metric_prefix.as_deref();
    let misnamed = scan.metrics.iter().flat_map(|(name, metric)| {
        naming_problems(name, metric.kind, prefix)
            .into_iter()
            .map(|problem| Finding::error(NAME, metric.path.as_str(), problem).at_line(metric.line))
    });
    missing.chain(unresolved).chain(misnamed).collect()
}

/// Emitted product metrics that no dashboard or alert queries. Catalog metrics are exempt:
/// Baukit's own dashboards and alerts query every one of them.
fn unused_metric_findings(
    emitted: &BTreeMap<String, EmittedMetric>,
    usage: &Usage,
) -> Vec<Finding> {
    let used = usage.used_metrics();
    emitted
        .iter()
        .filter(|(name, _)| !CATALOG_METRICS.contains(&name.as_str()))
        .filter(|(name, _)| !used.contains(name.as_str()))
        .map(|(name, metric)| {
            Finding::error(
                NAME,
                metric.path.as_str(),
                format!(
                    "no dashboard or alert uses emitted metric `{name}`; add a panel or an alert, or delete the metric"
                ),
            )
            .at_line(metric.line)
        })
        .collect()
}

/// A pack as a configuration without sources, sharing the product's datasource uids.
fn pack_config(pack: &ObservabilityPack, product: &ObservabilityConfig) -> ObservabilityConfig {
    ObservabilityConfig {
        dashboards: pack.dashboards.clone(),
        rules: pack.rules.clone(),
        metrics: pack.metrics.clone(),
        datasource_uids: product.datasource_uids.clone(),
        ..ObservabilityConfig::default()
    }
}

struct Check<'a> {
    root: &'a Path,
    config: &'a ObservabilityConfig,
    emitted: &'a BTreeMap<String, EmittedMetric>,
    unbucketed: &'a BTreeSet<&'a str>,
    catalog: bool,
    patterns: Patterns,
    usage: Usage,
    findings: Vec<Finding>,
}

/// A rule file's display path and content.
struct RuleFile {
    path: String,
    content: String,
}

impl<'a> Check<'a> {
    fn new(
        root: &'a Path,
        config: &'a ObservabilityConfig,
        emitted: &'a BTreeMap<String, EmittedMetric>,
        unbucketed: &'a BTreeSet<&'a str>,
        catalog: bool,
    ) -> Result<Self> {
        Ok(Self {
            root,
            config,
            emitted,
            unbucketed,
            catalog,
            patterns: Patterns::new()?,
            usage: Usage::default(),
            findings: Vec::new(),
        })
    }

    fn run(mut self) -> Result<(Vec<Finding>, Usage)> {
        let emitted = self.emitted;
        let (listed, listed_histograms) = self.listed_metrics()?;
        let rule_files = self.rule_files()?;
        let recordings: BTreeSet<String> = rule_files
            .iter()
            .flat_map(|file| self.patterns.recording_rule_names(&file.content))
            .collect();
        self.check_recordings_do_not_shadow(&rule_files, emitted, &listed);
        let product_names = listed
            .iter()
            .map(String::as_str)
            .chain(emitted.keys().map(String::as_str));
        let histograms = listed_histograms.iter().map(String::as_str).chain(
            emitted
                .iter()
                .filter(|(_, metric)| metric.kind == MetricKind::Histogram)
                .map(|(name, _)| name.as_str()),
        );
        let allowed = allowed_metric_names(
            self.catalog,
            product_names,
            histograms,
            recordings.iter().map(String::as_str),
        );
        self.check_dashboards(&allowed)?;
        self.check_rules(&rule_files, &allowed);
        Ok((self.findings, self.usage))
    }

    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.findings.push(Finding::error(NAME, path, message));
    }

    /// Files named by the configured entries: a file as is, a directory's direct children by extension.
    fn configured_files(
        &mut self,
        entries: &[String],
        extensions: &[&str],
    ) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for entry in entries {
            let path = self.root.join(entry);
            if path.is_file() {
                files.push(path);
            } else if path.is_dir() {
                files.extend(directory_files(&path, extensions)?);
            } else {
                self.error(
                    entry.as_str(),
                    "configured in [observability] but does not exist",
                );
            }
        }
        Ok(files)
    }

    fn listed_metrics(&mut self) -> Result<(Vec<String>, Vec<String>)> {
        let mut names = Vec::new();
        let mut histograms = Vec::new();
        let entries = self.config.metrics.clone();
        for path in self.configured_files(&entries, &[])? {
            let text = read(&path)?;
            let list = parse_metric_list(&text);
            let display = relative(self.root, &path);
            for (line, problem) in list.problems {
                self.findings
                    .push(Finding::error(NAME, display.as_str(), problem).at_line(line));
            }
            for (line, name) in list.histograms {
                if self.unbucketed.contains(name.as_str()) {
                    self.findings.push(
                        Finding::error(NAME, display.as_str(), without_buckets(&name))
                            .at_line(line),
                    );
                }
                histograms.push(name);
            }
            names.extend(list.names);
        }
        Ok((names, histograms))
    }

    fn rule_files(&mut self) -> Result<Vec<RuleFile>> {
        let entries = self.config.rules.clone();
        self.configured_files(&entries, RULE_EXTENSIONS)?
            .into_iter()
            .map(|path| {
                Ok(RuleFile {
                    path: relative(self.root, &path),
                    content: read(&path)?,
                })
            })
            .collect()
    }

    fn check_recordings_do_not_shadow(
        &mut self,
        rule_files: &[RuleFile],
        emitted: &BTreeMap<String, EmittedMetric>,
        listed: &[String],
    ) {
        for file in rule_files {
            for expression in self.patterns.rule_expressions(&file.content) {
                let Some(rule) = expression.rule.filter(|rule| rule.kind == "record") else {
                    continue;
                };
                let shadows = emitted.contains_key(&rule.name)
                    || listed.contains(&rule.name)
                    || promql::CATALOG_METRICS.contains(&rule.name.as_str());
                if shadows {
                    self.findings.push(
                        Finding::error(
                            NAME,
                            file.path.as_str(),
                            format!("recording rule '{}' shadows an emitted metric", rule.name),
                        )
                        .at_line(expression.line),
                    );
                }
            }
        }
    }

    fn expression_problems(&self, expression: &str, allowed: &BTreeSet<String>) -> Vec<String> {
        let mut problems = self.patterns.lint_expression(expression, allowed);
        let references = self.patterns.metric_references(expression);
        problems.extend(
            references
                .iter()
                .filter_map(|series| series.strip_suffix(BUCKET_SUFFIX))
                .filter(|histogram| self.unbucketed.contains(histogram))
                .map(without_buckets),
        );
        problems
    }

    fn check_dashboards(&mut self, allowed: &BTreeSet<String>) -> Result<()> {
        let entries = self.config.dashboards.clone();
        for path in self.configured_files(&entries, DASHBOARD_EXTENSIONS)? {
            let display = relative(self.root, &path);
            let document: serde_json::Value = match serde_json::from_str(&read(&path)?) {
                Ok(document) => document,
                Err(error) => {
                    self.error(display, format!("invalid dashboard JSON: {error}"));
                    continue;
                }
            };
            for (location, expression) in dashboards::expressions(&document, &display) {
                for problem in self.expression_problems(&expression, allowed) {
                    self.error(location.as_str(), problem);
                }
                self.usage
                    .add_query(self.patterns.metric_references(&expression));
            }
            for (location, problem) in
                dashboards::datasource_problems(&document, &display, &self.config.datasource_uids)
            {
                self.error(location, problem);
            }
            for (location, problem) in dashboards::exemplar_problems(&document, &display) {
                self.error(location, problem);
            }
        }
        Ok(())
    }

    fn check_rules(&mut self, rule_files: &[RuleFile], allowed: &BTreeSet<String>) {
        for file in rule_files {
            for expression in self.patterns.rule_expressions(&file.content) {
                for problem in self.expression_problems(&expression.expression, allowed) {
                    self.findings.push(
                        Finding::error(NAME, file.path.as_str(), problem).at_line(expression.line),
                    );
                }
                let references = self.patterns.metric_references(&expression.expression);
                match expression.rule {
                    Some(rule) if rule.kind == "record" => {
                        self.usage.add_recording(&rule.name, references);
                    }
                    _ => self.usage.add_query(references),
                }
            }
        }
    }
}

/// A product metric that `sources` emit but no `metrics` list names.
pub(super) struct UnlistedMetric {
    pub name: String,
    pub path: String,
    pub line: usize,
}

/// Metrics outside Baukit's catalog that the configured `sources` emit and the `metrics` lists
/// leave out. Missing sources and lists are skipped here; the `observability` rule reports them.
pub(super) fn unlisted_metrics(
    root: &Path,
    config: &ObservabilityConfig,
) -> Result<Vec<UnlistedMetric>> {
    let emitted = scan_sources(root, config)?.metrics;
    let mut listed = BTreeSet::new();
    for entry in &config.metrics {
        let path = root.join(entry);
        if path.is_file() {
            listed.extend(parse_metric_list(&read(&path)?).names);
        }
    }
    Ok(emitted
        .into_iter()
        .filter(|(name, _)| !promql::CATALOG_METRICS.contains(&name.as_str()))
        .filter(|(name, _)| !listed.contains(name))
        .map(|(name, metric)| UnlistedMetric {
            name,
            path: metric.path,
            line: metric.line,
        })
        .collect())
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.contains(&extension))
}

fn directory_files(directory: &Path, extensions: &[&str]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)
        .with_context(|| format!("failed to list {}", directory.display()))?
    {
        let path = entry?.path();
        if path.is_file() && has_extension(&path, extensions) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use anyhow::{Context, Result};

    use super::{Check, promql::CATALOG_METRICS};
    use crate::check::config::CheckConfig;

    #[test]
    fn baukits_dashboards_and_alerts_query_every_catalog_metric() -> Result<()> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("cli/ has a parent")?;
        let config = CheckConfig::load(root)?
            .observability
            .context("baukit configures [observability]")?;
        let (_, usage) =
            Check::new(root, &config, &BTreeMap::new(), &BTreeSet::new(), true)?.run()?;
        let used = usage.used_metrics();
        let unused: Vec<&str> = CATALOG_METRICS
            .iter()
            .copied()
            .filter(|name| !used.contains(name))
            .collect();
        assert_eq!(unused, Vec::<&str>::new());
        Ok(())
    }
}
