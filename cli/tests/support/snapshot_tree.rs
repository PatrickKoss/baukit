//! Reads a generated tree and renders the golden `tests/snapshots/*.tree` format, plus the
//! `*.bodies` file that stores small text files so a failure shows a line diff.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;
use sha2::{Digest, Sha256};
use similar::TextDiff;

const SYMLINK_MARKER: &[u8] = b"\0symlink\0";
/// Text files below this size get their body stored in `*.bodies`.
pub const BODY_LIMIT_BYTES: usize = 4096;
const BODY_HEADER: &str = "=== ";
const BLESS_HINT: &str =
    "read the diff, then run `cargo run --manifest-path cli/Cargo.toml --example bless_snapshots`";

/// Maps each file to its bytes. A symlink maps to a marker plus its target, so the snapshot records
/// the link instead of the file it points at.
pub fn read_tree(root: &Path) -> anyhow::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut tree = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let path = entry?.path();
            if is_python_cache_artifact(&path) {
                continue;
            }
            let relative = path.strip_prefix(root)?.to_path_buf();
            if path.symlink_metadata()?.file_type().is_symlink() {
                let mut contents = SYMLINK_MARKER.to_vec();
                contents.extend_from_slice(fs::read_link(&path)?.as_os_str().as_encoded_bytes());
                tree.insert(relative, contents);
            } else if path.is_dir() {
                stack.push(path);
            } else {
                let contents =
                    fs::read(&path).with_context(|| format!("read {}", path.display()))?;
                tree.insert(relative, contents);
            }
        }
    }
    Ok(tree)
}

/// Renders one `<sha256>  <path>` line per file and `-> <target>  <path>` per symlink.
pub fn render_hash_snapshot(tree: &BTreeMap<PathBuf, Vec<u8>>) -> String {
    let mut snapshot = String::new();
    for (path, contents) in tree {
        let fingerprint = match symlink_target(contents) {
            Some(target) => format!("-> {}", String::from_utf8_lossy(target)),
            None => sha256_hex(contents),
        };
        snapshot.push_str(&format!("{fingerprint}  {}\n", path.display()));
    }
    snapshot
}

/// Returns the link target when `contents` came from a symlink in [`read_tree`].
pub fn symlink_target(contents: &[u8]) -> Option<&[u8]> {
    contents.strip_prefix(SYMLINK_MARKER)
}

pub fn sha256_hex(contents: &[u8]) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_python_cache_artifact(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "__pycache__")
        || path.extension().is_some_and(|extension| extension == "pyc")
}

/// The golden hash file of one flavor.
pub fn tree_snapshot_path(name: &str) -> PathBuf {
    snapshot_directory().join(format!("{name}.tree"))
}

/// The stored bodies of one flavor's small text files.
pub fn bodies_snapshot_path(name: &str) -> PathBuf {
    snapshot_directory().join(format!("{name}.bodies"))
}

fn snapshot_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

fn stored_body(contents: &[u8]) -> Option<&str> {
    if contents.len() >= BODY_LIMIT_BYTES || symlink_target(contents).is_some() {
        return None;
    }
    std::str::from_utf8(contents).ok()
}

/// Renders `=== <bytes> <path>` followed by the body and a newline, for every text file under
/// [`BODY_LIMIT_BYTES`]. The byte count lets a body hold any line, the header included.
pub fn render_bodies(tree: &BTreeMap<PathBuf, Vec<u8>>) -> String {
    let mut rendered = String::new();
    for (path, contents) in tree {
        if let Some(body) = stored_body(contents) {
            rendered.push_str(&format!("{BODY_HEADER}{} {}\n", body.len(), path.display()));
            rendered.push_str(body);
            rendered.push('\n');
        }
    }
    rendered
}

fn parse_bodies(mut text: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let mut bodies = BTreeMap::new();
    while !text.is_empty() {
        let (header, rest) = text
            .split_once('\n')
            .context("body header without newline")?;
        let (length, path) = header
            .strip_prefix(BODY_HEADER)
            .and_then(|header| header.split_once(' '))
            .with_context(|| format!("malformed body header `{header}`"))?;
        let length: usize = length.parse()?;
        let body = rest.get(..length).context("body shorter than its header")?;
        text = rest
            .get(length..)
            .and_then(|rest| rest.strip_prefix('\n'))
            .with_context(|| format!("body of {path} does not end where its header says"))?;
        bodies.insert(path.to_owned(), body.to_owned());
    }
    Ok(bodies)
}

fn parse_fingerprints(text: &str) -> BTreeMap<&str, &str> {
    text.lines()
        .filter_map(|line| line.rsplit_once("  "))
        .map(|(fingerprint, path)| (path, fingerprint))
        .collect()
}

fn describe_change(
    report: &mut String,
    path: &str,
    stored: Option<&String>,
    actual: Option<&String>,
) {
    let (Some(stored), Some(actual)) = (stored, actual) else {
        report.push_str(&format!(
            "changed {path} (no stored body: binary or {BODY_LIMIT_BYTES} bytes or more)\n"
        ));
        return;
    };
    let diff = TextDiff::from_lines(stored.as_str(), actual.as_str());
    report.push_str(&format!(
        "changed {path}\n{}",
        diff.unified_diff()
            .context_radius(2)
            .header(&format!("a/{path}"), &format!("b/{path}"))
    ));
}

/// Compares `tree` with the stored `<name>.tree` and `<name>.bodies`. Returns `None` when both
/// match, else a report naming every added, removed and changed path, with a line diff for
/// each changed file that has a stored body.
pub fn tree_report(
    name: &str,
    tree: &BTreeMap<PathBuf, Vec<u8>>,
) -> anyhow::Result<Option<String>> {
    let actual_hashes = render_hash_snapshot(tree);
    let actual_bodies = render_bodies(tree);
    let stored_hashes = fs::read_to_string(tree_snapshot_path(name)).unwrap_or_default();
    let stored_bodies = fs::read_to_string(bodies_snapshot_path(name)).unwrap_or_default();
    if actual_hashes == stored_hashes && actual_bodies == stored_bodies {
        return Ok(None);
    }
    let stored = parse_fingerprints(&stored_hashes);
    let actual = parse_fingerprints(&actual_hashes);
    let stored_text = parse_bodies(&stored_bodies)?;
    let actual_text = parse_bodies(&actual_bodies)?;
    let mut report =
        format!("generated {name} tree differs from tests/snapshots/{name}.tree; {BLESS_HINT}\n");
    for (path, fingerprint) in &actual {
        match stored.get(path) {
            None => {
                report.push_str(&format!("added {path}\n"));
            }
            Some(previous) if previous != fingerprint => {
                describe_change(
                    &mut report,
                    path,
                    stored_text.get(*path),
                    actual_text.get(*path),
                );
            }
            Some(_) => {}
        }
    }
    for path in stored.keys().filter(|path| !actual.contains_key(*path)) {
        report.push_str(&format!("removed {path}\n"));
    }
    if actual_hashes == stored_hashes {
        report.push_str(&format!("tests/snapshots/{name}.bodies is out of date\n"));
    }
    Ok(Some(report))
}
