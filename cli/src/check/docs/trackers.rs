use std::{collections::BTreeSet, path::Path};

use anyhow::Result;
use regex::Regex;

use super::{Kind, Problem, plans::is_plan_path, read};
use crate::check::walk;

const TRACKER_FOLDERS: &[&str] = &[
    "archive",
    "evidence",
    "experiments",
    "handover",
    "playtests",
    "reports",
    "tickets",
];
/// Directories whose file names carry the date of an event, not of a piece of work.
const INCIDENTS: &str = "docs/incidents/";
/// Runbooks are named after their alert, which may say `audit` or `plan`.
const RUNBOOKS: &str = "docs/runbooks/";
const ADRS: &str = "docs/adr/";
const CHANGELOG: &str = "CHANGELOG";

/// A file name whose last word is one of these records a finished piece of work.
const TRACKER_ENDINGS: &[&str] = &[
    "adoption",
    "audit",
    "handoff",
    "handover",
    "plan",
    "plans",
    "results",
    "validation",
];
/// `weekly-plan.md` describes a plan the product makes for its users.
const RECURRING: &[&str] = &["daily", "weekly", "monthly", "yearly"];
const DATE_IN_NAME: &str = r"(?:^|\D)20\d{2}-?(?:0[1-9]|1[0-2])-?(?:0[1-9]|[12]\d|3[01])(?:\D|$)";
const MILESTONE_IN_NAME: &str = r"(?:^|[-_.])m\d+[-_.]";
const REVIEW_ROUND: &str = "review-round";

const MIN_STATUS_ROWS: usize = 3;
const MIN_LOG_ENTRIES: usize = 2;
const MIN_MILESTONE_HEADINGS: usize = 3;
const MIN_COMMITS: usize = 3;
const STATUS_COLUMNS: &[&str] = &["status", "state"];
const WORK_STATES: &[&str] = &["running", "done", "landed"];
const LOG_HEADING: &str = r"(?i)^#{1,6}\s+(?:[\w-]+\s+)?log\s*$";
const LOG_ENTRY: &str = r"^\W*(?:20\d{2}-\d{2}-\d{2}|\d{1,2}\.\d{1,2}\.20\d{2})\b";
const MILESTONE_HEADING: &str = r"^#{1,6}\s.*\b([A-UW-Z]{1,2}\d{1,2}\.\d{1,2})\b";
const COMMIT_HASH: &str = r"(?:^|[\s`(\[/])([0-9a-f]{7,40})(?:$|[\s`)\],.;:])";
const FENCE: &str = "```";

pub(super) fn name_problems(markdown: &[String]) -> Result<Vec<Problem>> {
    let names = NamePatterns::new()?;
    Ok(markdown
        .iter()
        .filter(|path| !is_plan_path(path))
        .filter_map(|path| {
            if let Some(folder) = tracker_folder(path) {
                return Some(Problem::new(
                    Kind::Tracker,
                    path,
                    format!("`{folder}/` holds records of finished work, which git keeps; move what is still true into a guide, an ADR or an issue, then delete the file"),
                ));
            }
            let exempt = [INCIDENTS, RUNBOOKS, ADRS]
                .iter()
                .any(|directory| path.starts_with(directory));
            if exempt || !names.is_tracker(walk::file_name(Path::new(path.as_str()))) {
                return None;
            }
            Some(Problem::new(
                Kind::Tracker,
                path,
                "the name says plan, audit, upgrade, adoption, results, validation, handover or a date; an open plan lives in docs/plans/<slug>.md, and finished work goes: file open items as issues, then delete the file",
            ))
        })
        .collect())
}

fn tracker_folder(path: &str) -> Option<&str> {
    let (folders, _) = path.rsplit_once('/')?;
    folders
        .split('/')
        .find(|folder| TRACKER_FOLDERS.contains(folder))
}

struct NamePatterns {
    date: Regex,
    milestone: Regex,
}

impl NamePatterns {
    fn new() -> Result<Self> {
        Ok(Self {
            date: Regex::new(DATE_IN_NAME)?,
            milestone: Regex::new(MILESTONE_IN_NAME)?,
        })
    }

    fn is_tracker(&self, name: &str) -> bool {
        let stem = name.strip_suffix(".md").unwrap_or(name).to_lowercase();
        let words: Vec<&str> = stem.split(['-', '_', '.', ' ']).collect();
        let ends_as_tracker = match words.as_slice() {
            [.., before, "plan" | "plans"] => !RECURRING.contains(before),
            [.., last] => TRACKER_ENDINGS.contains(last),
            [] => false,
        };
        let upgrade = stem.starts_with("baukit-") && stem.ends_with("-upgrade");
        let milestone_qa = stem.ends_with("-qa") && self.milestone.is_match(&stem);
        ends_as_tracker
            || upgrade
            || milestone_qa
            || stem.contains(REVIEW_ROUND)
            || self.date.is_match(&stem)
    }
}

/// Finds trackers by what they hold, for files whose name gives nothing away.
pub(super) fn status_log_problems(root: &Path, markdown: &[String]) -> Result<Vec<Problem>> {
    let signs = Signs::new()?;
    let mut found = Vec::new();
    for path in markdown.iter().filter(|path| may_hold_signs(path)) {
        let text = read(root, path)?.unwrap_or_default();
        let held = signs.in_text(&text);
        if !held.is_empty() {
            found.push(Problem::new(
                Kind::StatusLog,
                path,
                format!(
                    "tracks work instead of describing the product: {}; file open items as issues and keep only what is true today",
                    held.join(", ")
                ),
            ));
        }
    }
    Ok(found)
}

fn may_hold_signs(path: &str) -> bool {
    !is_plan_path(path)
        && !path.starts_with(INCIDENTS)
        && !path.starts_with(ADRS)
        && !walk::file_name(Path::new(path)).starts_with(CHANGELOG)
}

struct Signs {
    log_heading: Regex,
    log_entry: Regex,
    milestone: Regex,
    commit: Regex,
}

impl Signs {
    fn new() -> Result<Self> {
        Ok(Self {
            log_heading: Regex::new(LOG_HEADING)?,
            log_entry: Regex::new(LOG_ENTRY)?,
            milestone: Regex::new(MILESTONE_HEADING)?,
            commit: Regex::new(COMMIT_HASH)?,
        })
    }

    fn in_text(&self, text: &str) -> Vec<&'static str> {
        let prose = outside_fences(text);
        let mut held = Vec::new();
        if work_status_rows(&prose) >= MIN_STATUS_ROWS {
            held.push("a status column with running, done or landed");
        }
        if self.log_entries(&prose) >= MIN_LOG_ENTRIES {
            held.push("a log with dated entries");
        }
        if distinct(&self.milestone, &prose, |_| true) >= MIN_MILESTONE_HEADINGS {
            held.push("milestone IDs in headings");
        }
        if distinct(&self.commit, &prose, is_commit_hash) >= MIN_COMMITS {
            held.push("commit hashes");
        }
        held
    }

    fn log_entries(&self, lines: &[&str]) -> usize {
        let mut in_log = false;
        let mut level = 0;
        let mut entries = 0;
        for line in lines {
            let depth = line
                .chars()
                .take_while(|character| *character == '#')
                .count();
            if self.log_heading.is_match(line) {
                in_log = true;
                level = depth;
            } else if depth > 0 && depth <= level {
                in_log = false;
            } else if in_log && self.log_entry.is_match(line.trim_start_matches("| ")) {
                entries += 1;
            }
        }
        entries
    }
}

fn outside_fences(text: &str) -> Vec<&str> {
    let mut in_fence = false;
    text.lines()
        .filter(|line| {
            let fence = line.trim_start().starts_with(FENCE);
            in_fence ^= fence;
            !fence && !in_fence
        })
        .collect()
}

fn distinct(pattern: &Regex, lines: &[&str], keep: impl Fn(&str) -> bool) -> usize {
    lines
        .iter()
        .flat_map(|line| pattern.captures_iter(line))
        .filter_map(|captures| captures.get(1))
        .map(|found| found.as_str())
        .filter(|found| keep(found))
        .collect::<BTreeSet<_>>()
        .len()
}

fn is_commit_hash(word: &str) -> bool {
    word.bytes().any(|byte| byte.is_ascii_digit())
        && word.bytes().any(|byte| byte.is_ascii_alphabetic())
}

/// The table rows whose status cell starts with a word that says how far a piece of work is.
fn work_status_rows(lines: &[&str]) -> usize {
    let mut column = None;
    let mut rows = 0;
    for line in lines {
        let Some(cells) = table_cells(line) else {
            column = None;
            continue;
        };
        match column {
            None => column = Some(status_column(&cells)),
            Some(Some(position)) if is_work_state(cells.get(position).copied()) => rows += 1,
            Some(_) => {}
        }
    }
    rows
}

fn table_cells(line: &str) -> Option<Vec<&str>> {
    let row = line.trim().strip_prefix('|')?;
    Some(
        row.trim_end_matches('|')
            .split('|')
            .map(str::trim)
            .collect(),
    )
}

/// The status column of a table about something else: a table that starts with the status explains
/// the states themselves.
fn status_column(header: &[&str]) -> Option<usize> {
    header
        .iter()
        .position(|cell| STATUS_COLUMNS.contains(&cell.to_lowercase().as_str()))
        .filter(|position| *position > 0)
}

fn is_work_state(cell: Option<&str>) -> bool {
    let cell = cell.unwrap_or_default().to_lowercase();
    let first = cell
        .split(|character: char| !character.is_alphanumeric())
        .find(|word| !word.is_empty());
    first.is_some_and(|word| WORK_STATES.contains(&word))
}
