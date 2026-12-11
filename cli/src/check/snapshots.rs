use anyhow::Result;
use regex::Regex;

use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "snapshots";
const MAX_SNAPSHOT_LINES: usize = 200;
const SNAPSHOT_SUFFIX: &str = ".snap";
const PACKAGE_JSON: &str = "package.json";
const TEST_SUFFIXES: [&str; 8] = [
    ".test.ts",
    ".test.tsx",
    ".test.js",
    ".test.jsx",
    ".spec.ts",
    ".spec.tsx",
    ".spec.js",
    ".spec.jsx",
];

const TIMESTAMP: &str = r"\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}";
const UUID: &str = r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b";
const RENDERER_IMPORT: &str = r#"(?:from\s+|require\(\s*)['"](?:@testing-library/(?:react|react-native|preact|vue|svelte)|react-test-renderer|test-renderer)['"]"#;
const JEST_SCRIPT: &str = r#""([^"]+)"\s*:\s*"(.*\bjest(?:\s[^"]*)?)",?\s*$"#;
const JEST_COMMAND: &str = r"(?:^|[\s;&|(])jest(?:\s|$)";

/// Snapshots stay small, hold no live timestamps or ids, and never pin a rendered component
/// tree; Jest test scripts run with `--ci` so a missing snapshot fails instead of being written.
pub struct Snapshots;

impl Rule for Snapshots {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let patterns = Patterns::compile()?;
        let files = walk::files(context.root, |path| {
            let name = walk::file_name(path);
            name.ends_with(SNAPSHOT_SUFFIX) || name == PACKAGE_JSON || is_test_file(name)
        })?;
        let mut findings = Vec::new();
        for path in files {
            let Some(text) = walk::read_text(&path)? else {
                continue;
            };
            let shown = relative(context.root, &path);
            let name = walk::file_name(&path);
            if name.ends_with(SNAPSHOT_SUFFIX) {
                findings.extend(snapshot_findings(&patterns, &shown, &text));
            } else if name == PACKAGE_JSON {
                findings.extend(script_findings(&patterns, &shown, &text));
            } else {
                findings.extend(tree_snapshot_findings(&patterns, &shown, &text));
            }
        }
        Ok(findings)
    }
}

struct Patterns {
    timestamp: Regex,
    uuid: Regex,
    renderer_import: Regex,
    jest_script: Regex,
    jest_command: Regex,
}

impl Patterns {
    fn compile() -> Result<Self> {
        Ok(Self {
            timestamp: Regex::new(TIMESTAMP)?,
            uuid: Regex::new(UUID)?,
            renderer_import: Regex::new(RENDERER_IMPORT)?,
            jest_script: Regex::new(JEST_SCRIPT)?,
            jest_command: Regex::new(JEST_COMMAND)?,
        })
    }
}

fn is_test_file(name: &str) -> bool {
    TEST_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

fn snapshot_findings(patterns: &Patterns, shown: &str, text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let lines = text.lines().count();
    if lines > MAX_SNAPSHOT_LINES {
        findings.push(Finding::error(
            NAME,
            shown,
            format!("{lines} lines, over {MAX_SNAPSHOT_LINES}; snapshot the fields the test is about instead of the whole value"),
        ));
    }
    let checks = [
        (&patterns.timestamp, "an ISO timestamp", "[timestamp]"),
        (&patterns.uuid, "a UUID", "[uuid]"),
    ];
    for (pattern, what, placeholder) in checks {
        if let Some(line) = text.lines().position(|line| pattern.is_match(line)) {
            findings.push(
                Finding::error(
                    NAME,
                    shown,
                    format!("holds {what}; redact it to `{placeholder}` or use a fixed value"),
                )
                .at_line(line + 1),
            );
        }
    }
    findings
}

fn tree_snapshot_findings(patterns: &Patterns, shown: &str, text: &str) -> Vec<Finding> {
    if !patterns.renderer_import.is_match(text) {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(".toMatchSnapshot("))
        .map(|(index, _)| {
            Finding::error(
                NAME,
                shown,
                "`toMatchSnapshot()` in a test that renders components pins the whole tree; assert on roles, text or props instead",
            )
            .at_line(index + 1)
        })
        .collect()
}

fn script_findings(patterns: &Patterns, shown: &str, text: &str) -> Vec<Finding> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let captures = patterns.jest_script.captures(line)?;
            let command = captures.get(2)?.as_str();
            let runs_jest = command
                .split("&&")
                .any(|part| patterns.jest_command.is_match(part) && !part.contains("--ci"));
            runs_jest.then(|| {
                Finding::error(
                    NAME,
                    shown,
                    format!(
                        "script `{}` runs jest without `--ci`, so a missing snapshot is written instead of failing",
                        captures.get(1).map_or("", |key| key.as_str())
                    ),
                )
                .at_line(index + 1)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(findings: &[Finding]) -> Vec<String> {
        findings.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn long_snapshots_and_live_values_fail() -> Result<()> {
        let patterns = Patterns::compile()?;
        let long = "x\n".repeat(MAX_SNAPSHOT_LINES + 1);
        assert_eq!(snapshot_findings(&patterns, "a.snap", &long).len(), 1);
        assert!(
            snapshot_findings(&patterns, "a.snap", &"x\n".repeat(MAX_SNAPSHOT_LINES)).is_empty()
        );
        let live = "id: 3f2b8c1e-9d4a-4c6b-8e2f-1a2b3c4d5e6f\nat: 2026-12-11T10:00:00Z\n";
        assert_eq!(
            messages(&snapshot_findings(&patterns, "a.snap", live)),
            vec![
                "snapshots: a.snap:2: holds an ISO timestamp; redact it to `[timestamp]` or use a fixed value",
                "snapshots: a.snap:1: holds a UUID; redact it to `[uuid]` or use a fixed value",
            ]
        );
        assert!(snapshot_findings(&patterns, "a.snap", "id: [uuid]\nat: [timestamp]\n").is_empty());
        Ok(())
    }

    #[test]
    fn tree_snapshots_fail_only_in_rendering_tests() -> Result<()> {
        let patterns = Patterns::compile()?;
        let rendering = "import { render } from '@testing-library/react-native';\n\nexpect(view.getByTestId('card')).toMatchSnapshot();\n";
        assert_eq!(
            tree_snapshot_findings(&patterns, "a.test.tsx", rendering)
                .first()
                .and_then(|finding| finding.line),
            Some(3)
        );
        let plain = "import { parse } from './parse';\nexpect(parse('x')).toMatchSnapshot();\n";
        assert!(tree_snapshot_findings(&patterns, "a.test.ts", plain).is_empty());
        Ok(())
    }

    #[test]
    fn jest_scripts_need_ci() -> Result<()> {
        let patterns = Patterns::compile()?;
        let package = r#"{
  "scripts": {
    "test": "jest && pnpm run test:scripts",
    "test:coverage": "jest --ci --coverage",
    "test:web": "vitest run"
  },
  "devDependencies": {
    "jest": "30.2.0",
    "jest-expo": "54.0.0"
  }
}"#;
        assert_eq!(
            messages(&script_findings(&patterns, "package.json", package)),
            vec![
                "snapshots: package.json:3: script `test` runs jest without `--ci`, so a missing snapshot is written instead of failing"
            ]
        );
        Ok(())
    }
}
