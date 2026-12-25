//! Finds the browser protocols of TypeScript code: a web lock or a channel between tabs.

use std::path::Path;

use anyhow::Result;

use super::{
    rust_source::MODULE,
    writers::{Function, is_template},
};
use crate::check::{patterns::ast_grep_matches_in, relative, walk};

pub const WEB_LOCK: &str = "proto-ts-weblock";
pub const BROADCAST: &str = "proto-ts-broadcast";
const RULE_IDS: &str = "^proto-ts-";
const EXTENSIONS: [&str; 4] = ["ts", "tsx", "mts", "cts"];
/// What a file must contain for one of the rules to match.
const MARKERS: [&str; 2] = ["locks", "BroadcastChannel"];

pub struct BrowserProtocol {
    pub rule: &'static str,
    pub function: Function,
    pub line: usize,
}

pub fn find(root: &Path) -> Result<Vec<BrowserProtocol>> {
    let mut candidates = Vec::new();
    for path in walk::files(root, |path| {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| EXTENSIONS.contains(&extension))
            && !is_template(path.strip_prefix(root).unwrap_or(path))
    })? {
        let text = walk::read_text(&path)?.unwrap_or_default();
        if MARKERS.iter().any(|marker| text.contains(marker)) {
            candidates.push(relative(root, &path));
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    Ok(ast_grep_matches_in(root, RULE_IDS, &candidates)?
        .into_iter()
        .map(|found| BrowserProtocol {
            rule: if found.rule_id == WEB_LOCK {
                WEB_LOCK
            } else {
                BROADCAST
            },
            line: found.line(),
            function: Function {
                name: found
                    .capture("OWNER")
                    .map_or(MODULE, |name| name.trim_start_matches('#'))
                    .to_owned(),
                path: found.file,
            },
        })
        .collect())
}
