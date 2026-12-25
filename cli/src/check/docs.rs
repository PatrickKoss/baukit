use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};

use super::{
    CheckConfig, CheckContext, Finding, Rule,
    config::{CONFIG_FILE, DEFAULT_MAX_DOC_LINES, DocsConfig, DocsFindingKind as Kind, DocsWaiver},
    exceptions::{PathTarget, Waivable, Waiver, waive, waived_summary},
    relative, walk,
};
use crate::{manifest::ReleaseManifest, security_txt::CivilDate};

pub(in crate::check) mod links;
mod plans;
mod trackers;

use links::{link_targets, resolve};

const NAME: &str = "docs";
const MANIFEST: &str = "baukit.toml";
const DOCS_INDEX: &str = "docs/README.md";
const ADR_DIRECTORY: &str = "docs/adr";
const ADR_INDEX: &str = "docs/adr/README.md";
const NESTED_DOCS: &str = "docs";
const OPENSPEC: &str = "openspec/";
const ANIMATIONS: &str = "animations";
/// Imported trees; their docs belong to the project they came from.
const IMPORTED: &[&str] = &["upstream", "third_party"];
const AGENT_DIRECTORIES: &[&str] = &[".claude", ".agents"];
const CHANGELOG: &str = "CHANGELOG";
const INCIDENTS: &str = "docs/incidents/";
const PLANS: &str = "docs/plans/";
const GENERATED: &str = "docs/architecture.md";
const VERSION_PATTERN: &str = r"(?i)\bbaukit[ -]v?(\d+\.\d+\.\d+)\b";
const THREAT_MODEL: &str = "docs/threat-model.md";
const INDEX_FILE: &str = "README.md";
const OWNER_TODO: &str = "TODO(owner)";
const HOME_PATH_PATTERN: &str = r"(?:^|[^\w/.~-])/(?:home|Users)/[\w.-]+/[^\s/]";
const URL_SCHEME_SEPARATOR: &str = "://";
const ADR_SECTIONS: &[&str] = &["## Enforced by", "## History"];
const ADR_STATUS_HEADING: &str = "## Status";
const ADR_NUMBER_DIGITS: usize = 4;
const SUPERSEDED_DIGITS: usize = 4;
const DATE_LENGTH: usize = 10;
/// Byte offsets of the dashes in `YYYY-MM-DD`.
const DATE_SEPARATORS: [usize; 2] = [4, 7];

/// Product docs follow baukit's policy: every doc is indexed, ADRs carry their sections, plans
/// live in `docs/plans/` until they are done, and trackers, stale baukit versions and machine paths
/// do not exist.
pub struct Docs;

impl Rule for Docs {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(product) = Product::read(context.root)? else {
            return Ok(vec![Finding::note(
                NAME,
                MANIFEST,
                "missing; the docs rule checks generated products only",
            )]);
        };
        let docs = &context.config.docs;
        let (max_lines, limit_finding) = line_limit(docs);
        let problems = problems(context.root, &product, max_lines, CivilDate::today()?)?;
        let waivers: Vec<Waiver<PathTarget>> = docs.waivers.iter().map(Waiver::from).collect();
        let (mut findings, open) = waive(NAME, &waivers, problems);
        findings.extend(limit_finding);
        findings.extend(open.into_iter().map(Problem::into_finding));
        Ok(findings)
    }

    fn exceptions(&self, config: &CheckConfig, unused_waivers: usize) -> Option<String> {
        waived_summary(NAME, config.docs.waivers.len(), unused_waivers)
    }
}

/// The limit that applies, and what to say about it. A raise without a reason raises nothing.
fn line_limit(docs: &DocsConfig) -> (usize, Option<Finding>) {
    let limit = docs.max_lines;
    let reason = docs.max_lines_reason.as_deref();
    if limit <= DEFAULT_MAX_DOC_LINES {
        let unneeded = reason.map(|_| {
            Finding::error(
                NAME,
                CONFIG_FILE,
                format!("`[docs] max-lines-reason` explains no raise, `max-lines` is at most the default of {DEFAULT_MAX_DOC_LINES}; remove it"),
            )
        });
        return (limit, unneeded);
    }
    match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
        Some(reason) => {
            let raised =
                format!("`[docs] max-lines = {limit}` (default {DEFAULT_MAX_DOC_LINES}): {reason}");
            (limit, Some(Finding::note(NAME, CONFIG_FILE, raised)))
        }
        None => {
            let unexplained = format!(
                "`[docs] max-lines = {limit}` raises the default of {DEFAULT_MAX_DOC_LINES} without a `max-lines-reason`"
            );
            let finding = Finding::error(NAME, CONFIG_FILE, unexplained);
            (DEFAULT_MAX_DOC_LINES, Some(finding))
        }
    }
}

impl From<&DocsWaiver> for Waiver<PathTarget> {
    fn from(waiver: &DocsWaiver) -> Self {
        Self {
            rule: waiver.kind.key().to_owned(),
            target: PathTarget {
                path: waiver.path.clone(),
            },
            reason: waiver.reason.clone(),
        }
    }
}

struct Product {
    live: bool,
    template_version: Option<String>,
}

impl Product {
    fn read(root: &Path) -> Result<Option<Self>> {
        let path = root.join(MANIFEST);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let manifest: toml::Table =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        let release = ReleaseManifest::from_table(&manifest)?;
        let template_version = manifest
            .get("template_version")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        Ok(Some(Self {
            live: release.live,
            template_version,
        }))
    }
}

#[derive(Debug)]
struct Problem {
    kind: Kind,
    target: PathTarget,
    line: Option<usize>,
    message: String,
}

impl Problem {
    fn new(kind: Kind, path: &str, message: impl Into<String>) -> Self {
        Self {
            kind,
            target: PathTarget {
                path: path.to_owned(),
            },
            line: None,
            message: message.into(),
        }
    }

    fn at_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    fn into_finding(self) -> Finding {
        let finding = Finding::error(
            NAME,
            self.target.path,
            format!("{}: {}", self.kind.key(), self.message),
        );
        match self.line {
            Some(line) => finding.at_line(line),
            None => finding,
        }
    }
}

impl Waivable for Problem {
    type Target = PathTarget;

    fn rule(&self) -> &str {
        self.kind.key()
    }

    fn target(&self) -> &PathTarget {
        &self.target
    }
}

fn problems(
    root: &Path,
    product: &Product,
    max_lines: usize,
    today: CivilDate,
) -> Result<Vec<Problem>> {
    let markdown = markdown_files(root)?;
    let mut found = index_problems(root, &markdown)?;
    found.extend(adr_problems(root, &markdown)?);
    found.extend(plans::plan_problems(root, &markdown, today)?);
    found.extend(plans::reference_problems(root)?);
    found.extend(trackers::name_problems(&markdown)?);
    found.extend(trackers::status_log_problems(root, &markdown)?);
    found.extend(home_path_problems(root, &markdown)?);
    if let Some(version) = &product.template_version {
        found.extend(version_problems(root, &markdown, version)?);
    }
    found.extend(length_problems(root, &markdown, max_lines)?);
    if product.live {
        found.extend(threat_model_problems(root)?);
    }
    Ok(found)
}

/// The docs a product keeps for people, as sorted relative paths: Markdown at the repository root,
/// in any `docs/` directory, directly in `animations/` and under `openspec/`.
fn markdown_files(root: &Path) -> Result<Vec<String>> {
    Ok(walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "md")
    })?
    .iter()
    .map(|path| relative(root, path))
    .filter(|path| is_product_doc(path))
    .collect())
}

fn is_product_doc(path: &str) -> bool {
    let Some((directory, _)) = path.rsplit_once('/') else {
        return true;
    };
    let folders: Vec<&str> = directory.split('/').collect();
    let foreign = folders
        .iter()
        .any(|folder| IMPORTED.contains(folder) || AGENT_DIRECTORIES.contains(folder));
    !foreign
        && (folders.contains(&NESTED_DOCS) || directory == ANIMATIONS || path.starts_with(OPENSPEC))
}

fn is_changelog(path: &str) -> bool {
    walk::file_name(Path::new(path)).starts_with(CHANGELOG)
}

fn version_problems(root: &Path, markdown: &[String], expected: &str) -> Result<Vec<Problem>> {
    let pattern = regex::Regex::new(VERSION_PATTERN)?;
    let mut found = Vec::new();
    let checked = markdown.iter().filter(|path| {
        !is_changelog(path)
            && !path.starts_with(&format!("{ADR_DIRECTORY}/"))
            && !path.starts_with(INCIDENTS)
            && !path.starts_with(PLANS)
    });
    for path in checked {
        let text = read(root, path)?.unwrap_or_default();
        let mut stale = text.lines().enumerate().filter_map(|(index, line)| {
            pattern
                .captures_iter(line)
                .filter_map(|captures| captures.get(1))
                .find(|version| version.as_str() != expected)
                .map(|version| (index, version.as_str()))
        });
        if let Some((index, version)) = stale.next() {
            let message = format!(
                "names baukit {version}, but baukit.toml pins {expected}{}; drop the version or the sentence",
                more_lines(stale.count())
            );
            found.push(Problem::new(Kind::StaleVersion, path, message).at_line(index + 1));
        }
    }
    Ok(found)
}

/// One finding per file keeps a long log of old versions from hiding the other findings.
fn more_lines(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => " (and 1 more line)".to_owned(),
        more => format!(" (and {more} more lines)"),
    }
}

fn length_problems(root: &Path, markdown: &[String], max_lines: usize) -> Result<Vec<Problem>> {
    let mut found = Vec::new();
    let checked = markdown
        .iter()
        .filter(|path| !is_changelog(path) && path.as_str() != GENERATED);
    for path in checked {
        let lines = read(root, path)?.unwrap_or_default().lines().count();
        if lines > max_lines {
            found.push(Problem::new(
                Kind::Length,
                path,
                format!("{lines} lines, over the limit of {max_lines}; cut what the code already says or split it by reader"),
            ));
        }
    }
    Ok(found)
}

fn read(root: &Path, relative: &str) -> Result<Option<String>> {
    let path = root.join(relative);
    if !path.is_file() {
        return Ok(None);
    }
    walk::read_text(&path)
}

fn index_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    if read(root, DOCS_INDEX)?.is_none() {
        return Ok(vec![Problem::new(
            Kind::Unindexed,
            DOCS_INDEX,
            "missing; link every doc under docs/ from it, grouped by reader",
        )]);
    }
    let reached = reachable(root, markdown)?;
    Ok(markdown
        .iter()
        .filter(|path| {
            path.starts_with("docs/")
                && path.as_str() != DOCS_INDEX
                && !plans::is_plan_path(path)
                && !reached.contains(path.as_str())
        })
        .map(|path| {
            Problem::new(
                Kind::Unindexed,
                path,
                format!("no link from {DOCS_INDEX} or an index page it links to"),
            )
        })
        .collect())
}

/// Docs reached from `docs/README.md` through its links and the `README.md` index pages it links to.
fn reachable(root: &Path, markdown: &[String]) -> Result<BTreeSet<String>> {
    let mut reached = BTreeSet::from([DOCS_INDEX.to_owned()]);
    let mut pending = VecDeque::from([DOCS_INDEX.to_owned()]);
    while let Some(page) = pending.pop_front() {
        let text = read(root, &page)?.unwrap_or_default();
        let directory = Path::new(&page).parent().unwrap_or_else(|| Path::new(""));
        for target in link_targets(&text) {
            let Some(resolved) = resolve(directory, target) else {
                continue;
            };
            for reached_page in link_pages(root, &resolved, markdown) {
                if reached.insert(reached_page.clone()) && is_index(&reached_page) {
                    pending.push_back(reached_page);
                }
            }
        }
    }
    Ok(reached)
}

fn is_index(path: &str) -> bool {
    walk::file_name(Path::new(path)) == INDEX_FILE
}

/// The Markdown files a link reaches: the file itself, a directory's `README.md`, or else every
/// Markdown file directly inside the directory.
fn link_pages(root: &Path, resolved: &str, markdown: &[String]) -> Vec<String> {
    let trimmed = resolved.trim_end_matches('/');
    if markdown.iter().any(|path| path == trimmed) {
        return vec![trimmed.to_owned()];
    }
    if !root.join(trimmed).is_dir() {
        return Vec::new();
    }
    let index = format!("{trimmed}/{INDEX_FILE}");
    if markdown.contains(&index) {
        return vec![index];
    }
    markdown
        .iter()
        .filter(|path| {
            Path::new(path.as_str()).parent() == Some(Path::new(trimmed)) && !trimmed.is_empty()
        })
        .cloned()
        .collect()
}

fn adr_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    let adrs: Vec<&String> = markdown
        .iter()
        .filter(|path| {
            Path::new(path.as_str()).parent() == Some(Path::new(ADR_DIRECTORY))
                && is_adr_name(walk::file_name(Path::new(path.as_str())))
        })
        .collect();
    if adrs.is_empty() {
        return Ok(Vec::new());
    }
    let index = read(root, ADR_INDEX)?;
    let mut found = Vec::new();
    if index.is_none() {
        found.push(Problem::new(
            Kind::Adr,
            ADR_INDEX,
            "missing; list every ADR with its status and keep the format there",
        ));
    }
    for path in adrs {
        let text = read(root, path)?.unwrap_or_default();
        found.extend(
            adr_text_problems(
                &text,
                index.as_deref(),
                walk::file_name(Path::new(path.as_str())),
            )
            .into_iter()
            .map(|message| Problem::new(Kind::Adr, path, message)),
        );
    }
    Ok(found)
}

fn is_adr_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    let (number, title) = stem.split_at_checked(ADR_NUMBER_DIGITS).unwrap_or(("", ""));
    number.len() == ADR_NUMBER_DIGITS
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && title.len() > 1
        && title.starts_with('-')
}

/// Without an index only the ADR's own problems count: the missing index is already one finding.
fn adr_text_problems(text: &str, index: Option<&str>, name: &str) -> Vec<String> {
    let mut found = Vec::new();
    if index.is_some_and(|index| !index.contains(name)) {
        found.push(format!("missing from {ADR_INDEX}"));
    }
    if !is_known_status(adr_status(text)) {
        found.push(
            "the `## Status` line must start with Proposed, Accepted, Amended YYYY-MM-DD, Superseded by NNNN or Deferred"
                .to_owned(),
        );
    }
    for section in ADR_SECTIONS {
        if !text.lines().any(|line| line.trim_end() == *section) {
            found.push(format!("no `{section}` section"));
        }
    }
    found
}

fn adr_status(text: &str) -> &str {
    text.lines()
        .skip_while(|line| line.trim_end() != ADR_STATUS_HEADING)
        .skip(1)
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

fn is_known_status(status: &str) -> bool {
    let rest = ["Proposed", "Accepted", "Deferred"]
        .iter()
        .find_map(|word| status.strip_prefix(word))
        .or_else(|| {
            let date = status.strip_prefix("Amended ")?;
            digits_then(date, DATE_LENGTH, |prefix| {
                prefix.bytes().enumerate().all(|(position, byte)| {
                    if DATE_SEPARATORS.contains(&position) {
                        byte == b'-'
                    } else {
                        byte.is_ascii_digit()
                    }
                })
            })
        })
        .or_else(|| {
            let number = status.strip_prefix("Superseded by ")?;
            digits_then(number, SUPERSEDED_DIGITS, |prefix| {
                prefix.bytes().all(|byte| byte.is_ascii_digit())
            })
        });
    rest.is_some_and(|rest| !rest.starts_with(|next: char| next.is_alphanumeric()))
}

fn digits_then(text: &str, length: usize, valid: impl Fn(&str) -> bool) -> Option<&str> {
    let (prefix, rest) = text.split_at_checked(length)?;
    valid(prefix).then_some(rest)
}

fn home_path_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    let pattern =
        regex::Regex::new(HOME_PATH_PATTERN).context("compiling the home path pattern")?;
    let mut found = Vec::new();
    for path in markdown {
        let text = read(root, path)?.unwrap_or_default();
        let mut hits = text
            .lines()
            .enumerate()
            .filter(|(_, line)| names_home_directory(&pattern, line));
        if let Some((index, _)) = hits.next() {
            let message = format!(
                "names a home directory path{}; use a path relative to the repository",
                more_lines(hits.count())
            );
            found.push(Problem::new(Kind::HomePath, path, message).at_line(index + 1));
        }
    }
    Ok(found)
}

fn names_home_directory(pattern: &regex::Regex, line: &str) -> bool {
    line.split_whitespace()
        .filter(|token| !token.contains(URL_SCHEME_SEPARATOR))
        .any(|token| pattern.is_match(token))
}

fn threat_model_problems(root: &Path) -> Result<Vec<Problem>> {
    let text = read(root, THREAT_MODEL)?.unwrap_or_default();
    Ok(text
        .lines()
        .enumerate()
        .filter(|(_, line)| has_bare_owner_todo(line))
        .map(|(index, _)| {
            Problem::new(
                Kind::ThreatModelTodo,
                THREAT_MODEL,
                "`[release] live = true` in baukit.toml, so every `TODO(owner)` needs an owner and a control; use the baukit-threat-model skill",
            )
            .at_line(index + 1)
        })
        .collect())
}

/// A `TODO(owner)` outside an inline code span; the template's own instructions quote it in one.
fn has_bare_owner_todo(line: &str) -> bool {
    line.match_indices(OWNER_TODO).any(|(position, _)| {
        line.get(..position)
            .is_some_and(|before| before.matches('`').count() % 2 == 0)
    })
}

#[cfg(test)]
#[path = "docs_tests.rs"]
mod tests;
