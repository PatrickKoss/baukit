//! `[patterns.global-tables]`: tables without an owner, which `rust-sql-unscoped-by-id` skips.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use regex::Regex;

use super::{Match, NAME};
use crate::check::{CONFIG_FILE, Finding};

const SQL_RULE_ID: &str = "rust-sql-unscoped-by-id";
static TABLE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(?:from|into)\s+([\w."]+)"#));

/// Drops the matches on listed tables. Reports an entry without a reason, whose matches stay, and an
/// entry that no match needs.
pub(super) fn exempt(
    matches: Vec<Match>,
    tables: &BTreeMap<String, String>,
) -> (Vec<Match>, Vec<Finding>) {
    let mut used = BTreeSet::new();
    let kept = matches
        .into_iter()
        .filter(|found| {
            let Some((table, reason)) =
                queried_table(found).and_then(|table| tables.get_key_value(table))
            else {
                return true;
            };
            used.insert(table.as_str());
            reason.trim().is_empty()
        })
        .collect();
    let findings = tables
        .iter()
        .filter_map(|(table, reason)| {
            let problem = if reason.trim().is_empty() {
                "has no reason; say why its rows have no owner"
            } else if !used.contains(table.as_str()) {
                "matches no query that looks a row up by id alone; remove the entry"
            } else {
                return None;
            };
            Some(Finding::error(
                NAME,
                CONFIG_FILE,
                format!("[patterns.global-tables] `{table}` {problem}"),
            ))
        })
        .collect();
    (kept, findings)
}

/// The table in front of the `WHERE id = $1` that ends the query.
fn queried_table(found: &Match) -> Option<&str> {
    if found.rule_id != SQL_RULE_ID {
        return None;
    }
    let pattern = TABLE.as_ref().ok()?;
    let (_, [table]) = pattern.captures_iter(&found.text).last()?.extract();
    Some(table)
}
