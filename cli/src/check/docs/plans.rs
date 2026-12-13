use std::path::Path;

use anyhow::Result;
use regex::Regex;

use super::{INDEX_FILE, Kind, Problem, read};
use crate::{
    check::{relative, walk},
    security_txt::CivilDate,
};

const DIRECTORY: &str = "docs/plans/";
const NESTED_DIRECTORY: &str = "/docs/plans/";
const FINISHED: &str = "every item is done `[x]` or dropped `[-]`; file what is left as issues, record decisions as ADRs, then delete the plan";
const MAX_DAYS: i64 = 60;
const CODE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "sh", "bash",
];
const MAKEFILE: &str = "Makefile";
const COMMENT_STARTS: &[&str] = &["//", "#", "*", "/*"];

const ISSUE_LINK: &str = r"https?://\S+/issues/\d+";
const END_DATE: &str = r"(?m)^\W*End(?:s| date)?\W+(\d{4}-\d{2}-\d{2})\b";
const PLAN_FILE: &str = r"docs/plans/[\w.-]*\w";

pub(super) fn is_plan_path(path: &str) -> bool {
    path.starts_with(DIRECTORY) || path.contains(NESTED_DIRECTORY)
}

pub(super) fn plan_problems(
    root: &Path,
    markdown: &[String],
    today: CivilDate,
) -> Result<Vec<Problem>> {
    let issue_link = Regex::new(ISSUE_LINK)?;
    let end_date = Regex::new(END_DATE)?;
    let mut found = Vec::new();
    for path in markdown.iter().filter(|path| is_plan_path(path)) {
        if walk::file_name(Path::new(path.as_str())) == INDEX_FILE {
            continue;
        }
        let text = read(root, path)?.unwrap_or_default();
        let messages = if is_finished(&text) {
            vec![FINISHED.to_owned()]
        } else {
            let mut open = Vec::new();
            if !issue_link.is_match(&text) {
                open.push("no link to an issue; add `Issue: https://.../issues/N`".to_owned());
            }
            let written = end_date
                .captures(&text)
                .and_then(|captures| captures.get(1))
                .and_then(|date| CivilDate::parse(date.as_str()));
            open.extend(end_date_problem(written, today));
            open
        };
        found.extend(
            messages
                .into_iter()
                .map(|message| Problem::new(Kind::Plan, path, message)),
        );
    }
    Ok(found)
}

fn end_date_problem(written: Option<CivilDate>, today: CivilDate) -> Option<String> {
    let Some(end) = written else {
        return Some(format!(
            "no end date; add `End: YYYY-MM-DD`, at most {MAX_DAYS} days from today"
        ));
    };
    let days = today.days_until(end);
    if days < 0 {
        return Some(
            "the end date has passed; finish and delete the plan, or set a new end date".to_owned(),
        );
    }
    (days > MAX_DAYS).then(|| format!("the end date is more than {MAX_DAYS} days away"))
}

/// Code that names a file in `docs/plans/` breaks when the plan is done and deleted.
pub(super) fn reference_problems(root: &Path) -> Result<Vec<Problem>> {
    let plan_file = Regex::new(PLAN_FILE)?;
    let mut found = Vec::new();
    for path in walk::files(root, is_code)? {
        let text = walk::read_text(&path)?.unwrap_or_default();
        found.extend(
            text.lines()
                .enumerate()
                .filter(|(_, line)| !is_comment(line) && plan_file.is_match(line))
                .map(|(index, _)| {
                    Problem::new(
                        Kind::PlanReference,
                        &relative(root, &path),
                        "code reads a file in docs/plans/, which goes when the plan is done; move what the code needs out of the plan",
                    )
                    .at_line(index + 1)
                }),
        );
    }
    Ok(found)
}

fn is_code(path: &Path) -> bool {
    walk::file_name(path) == MAKEFILE
        || path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| CODE_EXTENSIONS.contains(&extension))
}

fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    COMMENT_STARTS.iter().any(|start| line.starts_with(start))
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
