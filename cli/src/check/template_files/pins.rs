use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};
use regex::Regex;

use super::{Finding, NAME};

const VERSION_PATTERN: &str = r"(\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)";

/// A rendered line that carries the template version, as a pattern that captures each version.
struct PinLine {
    pattern: Regex,
}

impl PinLine {
    fn new(rendered: &str, version: &str) -> Result<Option<Self>> {
        if !rendered.contains(version) {
            return Ok(None);
        }
        let body = rendered
            .split(version)
            .map(regex::escape)
            .collect::<Vec<_>>()
            .join(VERSION_PATTERN);
        Ok(Some(Self {
            pattern: Regex::new(&format!("^{body}$"))?,
        }))
    }

    fn stale_version<'line>(&self, line: &'line str, expected: &str) -> Option<&'line str> {
        let captures = self.pattern.captures(line)?;
        captures
            .iter()
            .skip(1)
            .flatten()
            .map(|found| found.as_str())
            .find(|found| *found != expected)
    }
}

/// Finds lines in the tracked product files where the template renders `rendered_version` but the
/// product carries a version other than `expected`. Rendered lines are matched as patterns with
/// every version as a wildcard, so product edits on other lines never match.
pub(super) fn stale_pins<'path>(
    root: &Path,
    tracked: impl IntoIterator<Item = &'path String>,
    rendered: &BTreeMap<String, Vec<u8>>,
    rendered_version: &str,
    expected: &str,
) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for path in tracked {
        let Some(template) = rendered.get(path) else {
            continue;
        };
        let pins = pin_lines(&String::from_utf8_lossy(template), rendered_version)?;
        if pins.is_empty() {
            continue;
        }
        let Some(product) = read_text(root, path)? else {
            continue;
        };
        findings.extend(stale_lines(path, &product, &pins, expected));
    }
    Ok(findings)
}

fn pin_lines(template: &str, version: &str) -> Result<Vec<PinLine>> {
    let mut seen = BTreeSet::new();
    let mut pins = Vec::new();
    for line in template.lines().filter(|line| seen.insert(*line)) {
        pins.extend(PinLine::new(line, version)?);
    }
    Ok(pins)
}

fn stale_lines(path: &str, product: &str, pins: &[PinLine], expected: &str) -> Vec<Finding> {
    product
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let found = pins
                .iter()
                .find_map(|pin| pin.stale_version(line, expected))?;
            Some(
                Finding::error(
                    NAME,
                    path,
                    format!(
                        "template version pin is {found}, but baukit.toml template_version is {expected}; re-render the file from template {expected}"
                    ),
                )
                .at_line(index + 1),
            )
        })
        .collect()
}

fn read_text(root: &Path, path: &str) -> Result<Option<String>> {
    match fs::read(root.join(path)) {
        Ok(contents) => Ok(Some(String::from_utf8_lossy(&contents).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {path}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: &str = "scripts/quality-gate.sh";
    const TEMPLATE: &str =
        "echo start\n    baukit_root=$(cached_baukit_checkout v0.34.0) || exit 2\necho end\n";

    fn findings(product: &str, expected: &str) -> Result<Vec<String>> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("scripts"))?;
        fs::write(root.path().join(GATE), product)?;
        let rendered = BTreeMap::from([(GATE.to_owned(), TEMPLATE.as_bytes().to_vec())]);
        let tracked = [GATE.to_owned()];
        Ok(
            stale_pins(root.path(), &tracked, &rendered, "0.34.0", expected)?
                .iter()
                .map(ToString::to_string)
                .collect(),
        )
    }

    #[test]
    fn stale_pin_is_reported_with_line_and_versions() -> Result<()> {
        let product = TEMPLATE.replace("v0.34.0", "v0.32.0");
        assert_eq!(
            findings(&product, "0.34.0")?,
            vec![
                "template-files: scripts/quality-gate.sh:2: template version pin is 0.32.0, but baukit.toml template_version is 0.34.0; re-render the file from template 0.34.0"
            ]
        );
        Ok(())
    }

    #[test]
    fn current_pin_passes() -> Result<()> {
        assert!(findings(TEMPLATE, "0.34.0")?.is_empty());
        Ok(())
    }

    #[test]
    fn edits_on_other_lines_do_not_match() -> Result<()> {
        let product = format!("{TEMPLATE}echo pinned tool 1.2.3\n");
        assert!(findings(&product, "0.34.0")?.is_empty());
        Ok(())
    }
}
