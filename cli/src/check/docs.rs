use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};

use super::{
    CONFIG_FILE, CheckContext, Finding, Rule,
    config::{DocsFindingKind as Kind, DocsWaiver},
    relative, walk,
};
use crate::manifest::ReleaseManifest;

const NAME: &str = "docs";
const MANIFEST: &str = "baukit.toml";
const DOCS_INDEX: &str = "docs/README.md";
const ADR_DIRECTORY: &str = "docs/adr";
const ADR_INDEX: &str = "docs/adr/README.md";
const PLANS_DIRECTORY: &str = "docs/plans/";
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
/// live in `docs/plans/` until they are done, and trackers and machine paths do not exist.
pub struct Docs;

impl Rule for Docs {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(release) = release_manifest(context.root)? else {
            return Ok(vec![Finding::note(
                NAME,
                MANIFEST,
                "missing; the docs rule checks generated products only",
            )]);
        };
        let problems = problems(context.root, release.live)?;
        Ok(apply_waivers(problems, &context.config.docs.waivers))
    }
}

fn release_manifest(root: &Path) -> Result<Option<ReleaseManifest>> {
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
    let Some(section) = manifest.get("release") else {
        return Ok(Some(ReleaseManifest::default()));
    };
    let release = section
        .clone()
        .try_into::<ReleaseManifest>()
        .with_context(|| format!("invalid `[release]` in {}", path.display()))?;
    Ok(Some(release))
}

#[derive(Debug)]
struct Problem {
    kind: Kind,
    path: String,
    line: Option<usize>,
    message: String,
}

impl Problem {
    fn new(kind: Kind, path: &str, message: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.to_owned(),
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
            self.path,
            format!("{}: {}", self.kind.key(), self.message),
        );
        match self.line {
            Some(line) => finding.at_line(line),
            None => finding,
        }
    }
}

fn apply_waivers(problems: Vec<Problem>, waivers: &[DocsWaiver]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut valid = Vec::new();
    for waiver in waivers {
        if waiver
            .reason
            .as_deref()
            .is_some_and(|reason| !reason.trim().is_empty())
        {
            valid.push(waiver);
        } else {
            findings.push(Finding::error(
                NAME,
                CONFIG_FILE,
                format!(
                    "the docs waiver for `{}` ({}) has no reason; say why the finding is acceptable",
                    waiver.path,
                    waiver.kind.key()
                ),
            ));
        }
    }
    let waives = |waiver: &DocsWaiver, problem: &Problem| {
        waiver.path == problem.path && waiver.kind == problem.kind
    };
    for waiver in &valid {
        if !problems.iter().any(|problem| waives(waiver, problem)) {
            findings.push(Finding::error(
                NAME,
                CONFIG_FILE,
                format!(
                    "the docs waiver for `{}` ({}) matches no finding; remove it",
                    waiver.path,
                    waiver.kind.key()
                ),
            ));
        }
    }
    findings.extend(
        problems
            .into_iter()
            .filter(|problem| !valid.iter().any(|waiver| waives(waiver, problem)))
            .map(Problem::into_finding),
    );
    findings
}

fn problems(root: &Path, live: bool) -> Result<Vec<Problem>> {
    let markdown = markdown_files(root)?;
    let mut found = index_problems(root, &markdown)?;
    found.extend(adr_problems(root, &markdown)?);
    found.extend(plan_problems(root, &markdown)?);
    found.extend(tracker_problems(&markdown));
    found.extend(home_path_problems(root, &markdown)?);
    if live {
        found.extend(threat_model_problems(root)?);
    }
    Ok(found)
}

/// Markdown files under `docs/` and at the repository root, as sorted relative paths.
fn markdown_files(root: &Path) -> Result<Vec<String>> {
    Ok(walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "md")
    })?
    .iter()
    .map(|path| relative(root, path))
    .filter(|path| path.starts_with("docs/") || !path.contains('/'))
    .collect())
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
                && !path.starts_with(PLANS_DIRECTORY)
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

/// Local link targets in Markdown, inline and reference style, without anchors.
fn link_targets(text: &str) -> Vec<&str> {
    let mut targets = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some((_, after)) = rest.split_once("](") {
            let (target, remainder) = after.split_once(')').unwrap_or((after, ""));
            targets.push(target);
            rest = remainder;
        }
        if let Some(definition) = reference_definition(line) {
            targets.push(definition);
        }
    }
    targets.into_iter().filter_map(clean_target).collect()
}

fn reference_definition(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let (_, target) = trimmed.strip_prefix('[')?.split_once("]:")?;
    Some(target.trim())
}

fn clean_target(raw: &str) -> Option<&str> {
    let target = raw.trim().trim_start_matches('<');
    let target = target.split_whitespace().next()?;
    let target = target.trim_end_matches('>');
    let target = target.split('#').next()?;
    let external = target.contains("://") || target.starts_with("mailto:");
    (!target.is_empty() && !external).then_some(target)
}

/// Resolves `target` against the linking page's directory; `None` when it leaves the root.
fn resolve(directory: &Path, target: &str) -> Option<String> {
    let mut resolved = PathBuf::new();
    let joined = if let Some(absolute) = target.strip_prefix('/') {
        PathBuf::from(absolute)
    } else {
        directory.join(target)
    };
    for component in joined.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Some(resolved.to_string_lossy().replace('\\', "/"))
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

fn plan_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    let mut found = Vec::new();
    for path in markdown {
        let name = walk::file_name(Path::new(path.as_str()));
        if path.starts_with(PLANS_DIRECTORY) {
            if name == INDEX_FILE {
                continue;
            }
            let text = read(root, path)?.unwrap_or_default();
            if is_finished(&text) {
                found.push(Problem::new(
                    Kind::Plan,
                    path,
                    "every item is done `[x]` or dropped `[-]`; file what is left as issues, record decisions as ADRs, then delete the plan",
                ));
            }
        } else if is_plan_name(name) && has_checklist(&read(root, path)?.unwrap_or_default()) {
            found.push(Problem::new(
                Kind::Plan,
                path,
                "a plan lives in docs/plans/<slug>.md while it is open; move it there or delete it",
            ));
        }
    }
    Ok(found)
}

fn is_plan_name(name: &str) -> bool {
    let stem = name.strip_suffix(".md").unwrap_or(name).to_lowercase();
    stem.split(['-', '_', '.', ' '])
        .any(|token| token == "plan" || token == "plans")
}

/// A plan tracks items; a feature guide whose name says "plan", such as a weekly plan, has none.
fn has_checklist(text: &str) -> bool {
    text.lines().any(|line| checklist_mark(line).is_some())
}

fn is_finished(text: &str) -> bool {
    let marks: Vec<char> = text.lines().filter_map(checklist_mark).collect();
    !marks.is_empty() && marks.iter().all(|mark| matches!(mark, 'x' | 'X' | '-'))
}

fn checklist_mark(line: &str) -> Option<char> {
    let item = line.trim_start();
    let rest = item
        .strip_prefix("- [")
        .or_else(|| item.strip_prefix("* ["))
        .or_else(|| item.strip_prefix("+ ["))?;
    let mut chars = rest.chars();
    let mark = chars.next()?;
    (chars.next() == Some(']')).then_some(mark)
}

fn tracker_problems(markdown: &[String]) -> Vec<Problem> {
    markdown
        .iter()
        .filter(|path| is_tracker_name(walk::file_name(Path::new(path.as_str()))))
        .map(|path| {
            Problem::new(
                Kind::Tracker,
                path,
                "upgrade, adoption and audit trackers are not kept; file open items as issues, check findings against the code, then delete the file",
            )
        })
        .collect()
}

fn is_tracker_name(name: &str) -> bool {
    let upgrade = name
        .strip_prefix("baukit-")
        .and_then(|rest| rest.strip_suffix("-upgrade.md"))
        .is_some_and(|middle| !middle.is_empty());
    let adoption = name
        .strip_suffix("-adoption.md")
        .is_some_and(|stem| !stem.is_empty());
    let audit = name.ends_with(".md") && name.contains("AUDIT");
    upgrade || adoption || audit
}

fn home_path_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    let pattern =
        regex::Regex::new(HOME_PATH_PATTERN).context("compiling the home path pattern")?;
    let mut found = Vec::new();
    for path in markdown {
        let text = read(root, path)?.unwrap_or_default();
        found.extend(
            text.lines()
                .enumerate()
                .filter(|(_, line)| names_home_directory(&pattern, line))
                .map(|(index, _)| {
                    Problem::new(
                        Kind::HomePath,
                        path,
                        "names a home directory path; use a path relative to the repository",
                    )
                    .at_line(index + 1)
                }),
        );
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
