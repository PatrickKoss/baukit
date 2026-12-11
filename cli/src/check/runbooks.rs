//! `runbooks`: every alert in the configured rules has a runbook, and every runbook has the five
//! sections and at least one `triage` block whose query `baukit observe` can run. Findings are
//! notes until products have tagged their blocks.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use regex::Regex;

use super::{CheckContext, Finding, Rule, relative};
use crate::observe::{
    query::{Language, shape_problem},
    runbook::{ALLOWED_PLACEHOLDERS, Block, REQUIRED_SECTIONS, Runbook, placeholders},
};

const NAME: &str = "runbooks";
const RUNBOOK_PLACEHOLDER: &str = "RUNBOOK_BASE_URL/";
const RULE_EXTENSIONS: &[&str] = &["yml", "yaml"];
const PLACEHOLDER_STAND_IN: &str = "x";

pub struct Runbooks;

/// One runbook directory and the rule files whose alerts point into it.
struct RunbookSet {
    runbooks: String,
    rules: Vec<String>,
}

impl Rule for Runbooks {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(config) = &context.config.observability else {
            return Ok(Vec::new());
        };
        let main = config.runbooks.as_ref().map(|runbooks| RunbookSet {
            runbooks: runbooks.clone(),
            rules: [config.rules.as_slice(), config.runbook_rules.as_slice()].concat(),
        });
        let packs = config.packs.iter().filter_map(|pack| {
            pack.runbooks.as_ref().map(|runbooks| RunbookSet {
                runbooks: runbooks.clone(),
                rules: [pack.rules.as_slice(), pack.runbook_rules.as_slice()].concat(),
            })
        });
        let alert = Regex::new(r"^\s*-?\s*alert:\s*(\S+)\s*$")?;
        let url = Regex::new(r#"^\s*runbook_url:\s*["']?([^"'\s]+)"#)?;
        let mut findings = Vec::new();
        for set in main.into_iter().chain(packs) {
            findings.extend(alert_findings(context.root, &set, &alert, &url)?);
            for path in files(&context.root.join(&set.runbooks), &["md"])? {
                let text = fs::read_to_string(&path)
                    .with_context(|| format!("could not read {}", path.display()))?;
                findings.extend(runbook_findings(&relative(context.root, &path), &text));
            }
        }
        Ok(findings)
    }
}

fn alert_findings(
    root: &Path,
    set: &RunbookSet,
    alert: &Regex,
    url: &Regex,
) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for entry in &set.rules {
        for path in files(&root.join(entry), RULE_EXTENSIONS)? {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            let shown = relative(root, &path);
            for (line, name, target) in alerts(&content, alert, url) {
                let problem = match target {
                    None => Some("has no runbook_url".to_owned()),
                    Some(target) => target
                        .strip_prefix(RUNBOOK_PLACEHOLDER)
                        .map(|slug| root.join(&set.runbooks).join(format!("{slug}.md")))
                        .filter(|runbook| !runbook.is_file())
                        .map(|runbook| {
                            format!("runbook {} does not exist", relative(root, &runbook))
                        }),
                };
                if let Some(problem) = problem {
                    findings.push(note(&shown, format!("alert {name} {problem}")).at_line(line));
                }
            }
        }
    }
    Ok(findings)
}

/// (1-based line, alert name, runbook_url) for each alert rule in a rule file.
fn alerts(content: &str, alert: &Regex, url: &Regex) -> Vec<(usize, String, Option<String>)> {
    let mut found: Vec<(usize, String, Option<String>)> = Vec::new();
    for (index, line) in content.lines().enumerate() {
        if let Some(name) = alert.captures(line).and_then(|captures| captures.get(1)) {
            found.push((index + 1, name.as_str().to_owned(), None));
        } else if let Some(target) = url.captures(line).and_then(|captures| captures.get(1))
            && let Some(last) = found.last_mut()
        {
            last.2 = Some(target.as_str().to_owned());
        }
    }
    found
}

/// Problems in one runbook, all as notes.
fn runbook_findings(path: &str, text: &str) -> Vec<Finding> {
    let runbook = Runbook::parse(text);
    let mut findings = Vec::new();
    for section in REQUIRED_SECTIONS {
        if !runbook.sections.iter().any(|found| found == section) {
            findings.push(note(path, format!("has no `## {section}` section")));
        }
    }
    if runbook.triage_blocks().next().is_none() {
        findings.push(note(
            path,
            "has no triage block; tag a First checks block as ```promql triage id=<id>",
        ));
    }
    let mut ids = BTreeSet::new();
    for block in &runbook.blocks {
        findings.extend(
            block_problems(block, &mut ids)
                .into_iter()
                .map(|problem| note(path, problem).at_line(block.line)),
        );
    }
    findings
}

fn block_problems(block: &Block, ids: &mut BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(language) = Language::from_fence(&block.language) else {
        if block.triage.is_some() && block.language != "sql" {
            problems.push(format!(
                "`{}` blocks cannot be triage blocks",
                block.language
            ));
        }
        return problems;
    };
    let stand_in = placeholders(&block.body)
        .iter()
        .fold(block.body.clone(), |body, name| {
            body.replace(&format!("<{name}>"), PLACEHOLDER_STAND_IN)
        });
    let stand_in = stand_in.replace(&format!("[{PLACEHOLDER_STAND_IN}]"), "[5m]");
    if let Some(problem) = shape_problem(language, &stand_in) {
        problems.push(format!("{} block: {problem}", block.language));
    }
    if block.triage.is_none() {
        return problems;
    }
    match block.id() {
        None => problems.push("triage block has no id=<id>".to_owned()),
        Some(id) if !ids.insert(id.to_owned()) => {
            problems.push(format!("triage id `{id}` appears twice"));
        }
        Some(_) => {}
    }
    for name in placeholders(&block.body) {
        if !ALLOWED_PLACEHOLDERS.contains(&name.as_str()) {
            problems.push(format!(
                "triage block uses <{name}>; allowed: {}",
                ALLOWED_PLACEHOLDERS.join(", ")
            ));
        }
    }
    if let Some(expect) = block.expect()
        && let Err(error) = crate::observe::expect_problem(expect)
    {
        problems.push(error);
    }
    problems
}

fn note(path: &str, message: impl Into<String>) -> Finding {
    Finding::note(NAME, path, message)
}

/// `path` itself when it is a file, else its direct children with one of `extensions`, sorted.
fn files(path: &Path, extensions: &[&str]) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(path).with_context(|| format!("could not read {}", path.display()))? {
        let child = entry?.path();
        let matches = child
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extensions.contains(&extension));
        if child.is_file() && matches {
            found.push(child);
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "# BaukitX\n\n## Meaning\n\n## Impact\n\n## First checks\n\n\
        ```promql triage id=rate expect=\"> 1\"\nsum(rate(x{service=\"<service>\"}[<window>]))\n```\n\n\
        ```logql triage id=errors\n{service=\"<service>\"} |= \"error\"\n```\n\n\
        ```sql\nSELECT 1;\n```\n\n## Fix\n\n## Escalation\n";

    fn messages(text: &str) -> Vec<String> {
        runbook_findings("r.md", text)
            .into_iter()
            .map(|finding| {
                assert_eq!(finding.severity, super::super::Severity::Note);
                finding.message
            })
            .collect()
    }

    #[test]
    fn a_tagged_runbook_has_no_findings() {
        assert_eq!(messages(GOOD), Vec::<String>::new());
    }

    #[test]
    fn missing_sections_and_triage_blocks_are_notes() {
        let text = "# BaukitX\n\n## Meaning\n\n```promql\nup\n```\n";
        assert_eq!(
            messages(text),
            [
                "has no `## Impact` section",
                "has no `## First checks` section",
                "has no `## Fix` section",
                "has no `## Escalation` section",
                "has no triage block; tag a First checks block as ```promql triage id=<id>",
            ]
        );
    }

    #[test]
    fn broken_blocks_are_notes() {
        let text = GOOD
            .replace("[<window>]))", "[<window>])")
            .replace("{service=\"<service>\"} |=", "count_over_time(x) |=")
            .replace("id=errors", "id=rate")
            .replace("\"> 1\"", "\"about 1\"")
            .replace(
                "x{service=\"<service>\"}",
                "x{destination=\"<destination>\"}",
            );
        assert_eq!(
            messages(&text),
            [
                "promql block: unclosed `(`",
                "triage block uses <destination>; allowed: service, environment, namespace, window",
                "expect `about 1` needs a number after the operator",
                "logql block: LogQL needs a stream selector such as {service=\"<service>\"}",
                "triage id `rate` appears twice",
            ]
        );
    }

    #[test]
    fn alerts_need_a_runbook_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("rules")).unwrap();
        fs::create_dir_all(dir.path().join("runbooks")).unwrap();
        fs::write(dir.path().join("runbooks/present.md"), GOOD).unwrap();
        fs::write(
            dir.path().join("rules/a.yml"),
            "groups:\n  - rules:\n      - alert: Present\n        annotations:\n          \
             runbook_url: RUNBOOK_BASE_URL/present\n      - alert: Absent\n        annotations:\n          \
             runbook_url: RUNBOOK_BASE_URL/absent\n      - alert: Bare\n        expr: up\n",
        )
        .unwrap();
        let set = RunbookSet {
            runbooks: "runbooks".to_owned(),
            rules: vec!["rules".to_owned()],
        };
        let alert = Regex::new(r"^\s*-?\s*alert:\s*(\S+)\s*$").unwrap();
        let url = Regex::new(r#"^\s*runbook_url:\s*["']?([^"'\s]+)"#).unwrap();
        let findings: Vec<String> = alert_findings(dir.path(), &set, &alert, &url)
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            findings,
            [
                "runbooks: rules/a.yml:6: note: alert Absent runbook runbooks/absent.md does not exist",
                "runbooks: rules/a.yml:9: note: alert Bare has no runbook_url",
            ]
        );
    }
}
