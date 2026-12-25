//! `[patterns.adapter-crates]`: crates that hold adapters, which `rust-ambient-time-rng` skips.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::{Match, NAME};
use crate::check::{CONFIG_FILE, Finding};

const AMBIENT_RULE_ID: &str = "rust-ambient-time-rng";
const BACKEND_CRATES: &str = "backend/crates";

/// Drops the matches in listed crates. Reports an entry without a reason, whose matches stay, an
/// entry that names no crate and an entry that no match needs.
pub(super) fn exempt(
    root: &Path,
    matches: Vec<Match>,
    crates: &BTreeMap<String, String>,
) -> (Vec<Match>, Vec<Finding>) {
    let mut used = BTreeSet::new();
    let kept = matches
        .into_iter()
        .filter(|found| {
            let Some((name, reason)) = crate_of(found).and_then(|name| crates.get_key_value(name))
            else {
                return true;
            };
            used.insert(name.as_str());
            reason.trim().is_empty()
        })
        .collect();
    let findings = crates
        .iter()
        .filter_map(|(name, reason)| {
            let problem = if !is_crate_directory(root, name) {
                format!("names no crate; {BACKEND_CRATES}/{name} is not a directory")
            } else if reason.trim().is_empty() {
                "has no reason; say why the crate is an adapter".to_owned()
            } else if !used.contains(name.as_str()) {
                format!("matches no finding of `{AMBIENT_RULE_ID}`; remove the entry")
            } else {
                return None;
            };
            let message = format!("[patterns.adapter-crates] `{name}` {problem}");
            Some(Finding::error(NAME, CONFIG_FILE, message))
        })
        .collect();
    (kept, findings)
}

fn is_crate_directory(root: &Path, name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && root.join(BACKEND_CRATES).join(name).is_dir()
}

fn crate_of(found: &Match) -> Option<&str> {
    if found.rule_id != AMBIENT_RULE_ID {
        return None;
    }
    let path = found.file.strip_prefix(BACKEND_CRATES)?.strip_prefix('/')?;
    Some(path.split_once('/')?.0)
}
