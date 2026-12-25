//! `rust-sql-limited-lock-in-subquery` for `.sql` files, which ast-grep does not parse.

use std::{path::Path, sync::LazyLock};

use anyhow::{Context, Result};
use regex::{Captures, Regex};
use serde::Deserialize;

use super::NAME;
use crate::check::{Finding, relative, walk};
use crate::embedded::AST_GREP_RULES;

const RULE_FILE: &str = "rules/rust-sql-limited-lock-in-subquery.yml";
static COMMENT: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?s)--[^\n]*|/\*.*?\*/"));

#[derive(Deserialize)]
struct SqlRule {
    id: String,
    message: String,
    rule: Literal,
}

#[derive(Deserialize)]
struct Literal {
    regex: String,
}

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let source = AST_GREP_RULES
        .get_file(RULE_FILE)
        .and_then(include_dir::File::contents_utf8)
        .with_context(|| format!("the CLI embeds no {RULE_FILE}"))?;
    let SqlRule { id, message, rule } = serde_yaml_ng::from_str(source)?;
    let statement = Regex::new(&rule.regex)?;
    let comment = COMMENT.as_ref().map_err(Clone::clone)?;
    let files = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "sql")
    })?;
    let mut findings = Vec::new();
    for path in files {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        let code = comment.replace_all(&text, |found: &Captures<'_>| {
            let lines = found.get(0).map_or(0, |text| newlines(text.as_str()));
            format!(" {}", "\n".repeat(lines))
        });
        findings.extend(statement.find_iter(&code).map(|found| {
            let line = newlines(code.get(..found.start()).unwrap_or_default()) + 1;
            Finding::error(NAME, relative(root, &path), format!("{id}: {message}")).at_line(line)
        }));
    }
    Ok(findings)
}

fn newlines(text: &str) -> usize {
    text.matches('\n').count()
}
