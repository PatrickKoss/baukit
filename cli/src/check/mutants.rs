use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{CONFIG_FILE, CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "mutants";
const CARGO_CONFIG: &str = "mutants.toml";
const CARGO_CONFIG_DIR: &str = ".cargo";
const STRYKER_CONFIG: &str = "stryker.config.json";
const CARGO_MANIFEST: &str = "Cargo.toml";
const PNPM_WORKSPACE: &str = "pnpm-workspace.yaml";
const TEMPLATES_PREFIX: &str = "templates/";
const EXCLUDE_KEYS: [&str; 2] = ["exclude_re", "exclude_globs"];

/// The product keeps a mutation testing config, and every `exclude_re` and `exclude_globs`
/// entry in its cargo-mutants configs has a reason and fits `[mutants] max-excludes`.
pub struct Mutants;

impl Rule for Mutants {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let found = Found::scan(context.root)?;
        let mut findings = found.missing_configs();
        let mut excludes = 0;
        for path in &found.cargo_configs {
            let shown = relative(context.root, path);
            let text = walk::read_text(path)?.unwrap_or_default();
            let entries = match exclude_entries(&text) {
                Ok(entries) => entries,
                Err(message) => {
                    findings.push(Finding::error(NAME, shown, message));
                    continue;
                }
            };
            excludes += entries.len();
            findings.extend(
                entries
                    .iter()
                    .filter(|entry| !entry.has_reason)
                    .map(|entry| missing_reason(&shown, entry)),
            );
        }
        findings.extend(budget(excludes, context.config.mutants.max_excludes));
        Ok(findings)
    }
}

#[derive(Default)]
struct Found {
    cargo_configs: Vec<PathBuf>,
    stryker_configs: usize,
    rust_workspaces: usize,
    pnpm_workspaces: usize,
}

impl Found {
    fn scan(root: &Path) -> Result<Self> {
        let files = walk::files(root, |path| {
            !relative(root, path).starts_with(TEMPLATES_PREFIX)
                && matches!(
                    walk::file_name(path),
                    CARGO_CONFIG | STRYKER_CONFIG | CARGO_MANIFEST | PNPM_WORKSPACE
                )
        })?;
        let mut found = Self::default();
        for path in files {
            match walk::file_name(&path) {
                CARGO_CONFIG if is_in_cargo_dir(&path) => found.cargo_configs.push(path),
                STRYKER_CONFIG => found.stryker_configs += 1,
                PNPM_WORKSPACE => found.pnpm_workspaces += 1,
                CARGO_MANIFEST if is_workspace_manifest(&path)? => found.rust_workspaces += 1,
                _ => {}
            }
        }
        Ok(found)
    }

    fn missing_configs(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        if self.rust_workspaces > 0 && self.cargo_configs.is_empty() {
            findings.push(Finding::note(
                NAME,
                CARGO_CONFIG_DIR,
                format!("no {CARGO_CONFIG_DIR}/{CARGO_CONFIG}; add one next to the Cargo workspace so cargo-mutants runs with nextest and a timeout multiplier"),
            ));
        }
        if self.pnpm_workspaces > 0 && self.stryker_configs == 0 {
            findings.push(Finding::note(
                NAME,
                STRYKER_CONFIG,
                format!("no {STRYKER_CONFIG}; add one to the pnpm workspace so Stryker mutates the TypeScript"),
            ));
        }
        findings
    }
}

fn is_in_cargo_dir(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| walk::file_name(parent) == CARGO_CONFIG_DIR)
}

fn is_workspace_manifest(path: &Path) -> Result<bool> {
    let text = walk::read_text(path)?.unwrap_or_default();
    Ok(text.lines().any(|line| line.trim() == "[workspace]"))
}

fn missing_reason(shown: &str, entry: &Entry) -> Finding {
    Finding::error(
        NAME,
        shown,
        format!(
            "`{}` entry {} has no reason; put a `# reason` comment on its line or the line above",
            entry.key, entry.value
        ),
    )
    .at_line(entry.line)
}

fn budget(count: usize, max: usize) -> Option<Finding> {
    if count > max {
        return Some(Finding::error(
            NAME,
            CONFIG_FILE,
            format!(
                "{count} mutant excludes exceed `[mutants] max-excludes = {max}`; test the code instead of excluding it"
            ),
        ));
    }
    (count < max).then(|| {
        Finding::note(
            NAME,
            CONFIG_FILE,
            format!("{count} mutant excludes, lower `[mutants] max-excludes` to {count}"),
        )
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    key: &'static str,
    value: String,
    line: usize,
    has_reason: bool,
}

/// The `exclude_re` and `exclude_globs` strings in a cargo-mutants config, each with its line and
/// whether a comment on that line or directly above gives a reason.
fn exclude_entries(text: &str) -> Result<Vec<Entry>, String> {
    let table: toml::Table =
        toml::from_str(text).map_err(|error| format!("invalid TOML: {error}"))?;
    let mut entries = Vec::new();
    for key in EXCLUDE_KEYS {
        let Some(value) = table.get(key) else {
            continue;
        };
        let values =
            string_array(value).ok_or_else(|| format!("`{key}` must be an array of strings"))?;
        let tokens =
            array_tokens(text, key).ok_or_else(|| format!("cannot find the `{key}` array"))?;
        let strings: Vec<&Token> = tokens.iter().filter(|token| !token.comment).collect();
        if strings.len() != values.len() {
            return Err(format!(
                "cannot read the `{key}` entries; write one quoted string per line"
            ));
        }
        for (index, token) in tokens.iter().enumerate() {
            if token.comment {
                continue;
            }
            let trailing = tokens
                .get(index + 1)
                .is_some_and(|next| next.comment && next.line == token.line);
            let above = index
                .checked_sub(1)
                .and_then(|previous| tokens.get(previous))
                .is_some_and(|previous| previous.standalone && previous.line < token.line);
            entries.push(Entry {
                key,
                value: token.text.clone(),
                line: token.line,
                has_reason: trailing || above,
            });
        }
    }
    Ok(entries)
}

fn string_array(value: &toml::Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(toml::Value::as_str).collect()
}

struct Token {
    comment: bool,
    standalone: bool,
    text: String,
    line: usize,
}

/// The strings and non-empty comments between `key = [` and its closing bracket, plus a
/// comment directly above the key, which counts for the first entry.
fn array_tokens(text: &str, key: &str) -> Option<Vec<Token>> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| {
        line.trim_start()
            .strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    })?;
    let mut tokens = Vec::new();
    if let Some(above) = start.checked_sub(1).and_then(|index| lines.get(index))
        && is_reason(above.trim_start().strip_prefix('#'))
    {
        tokens.push(Token {
            comment: true,
            standalone: true,
            text: String::new(),
            line: start,
        });
    }
    let mut depth = 0usize;
    for (offset, line) in lines.iter().enumerate().skip(start) {
        let number = offset + 1;
        let body = if offset == start {
            line.split_once('=').map_or("", |(_, rest)| rest)
        } else {
            line
        };
        let mut chars = body.chars().peekable();
        while let Some(character) = chars.next() {
            match character {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let rest: String = chars.collect();
                        push_comment(
                            &mut tokens,
                            rest.split_once('#').map(|(_, comment)| comment),
                            number,
                        );
                        return Some(tokens);
                    }
                }
                '#' => {
                    let comment: String = chars.by_ref().collect();
                    push_comment(&mut tokens, Some(&comment), number);
                }
                '"' | '\'' => tokens.push(Token {
                    comment: false,
                    standalone: false,
                    text: quoted(&mut chars, character),
                    line: number,
                }),
                _ => {}
            }
        }
    }
    None
}

fn push_comment(tokens: &mut Vec<Token>, comment: Option<&str>, line: usize) {
    if is_reason(comment) {
        let standalone = tokens
            .last()
            .is_none_or(|last| last.comment || last.line < line);
        tokens.push(Token {
            comment: true,
            standalone,
            text: String::new(),
            line,
        });
    }
}

fn is_reason(comment: Option<&str>) -> bool {
    comment.is_some_and(|comment| !comment.trim().is_empty())
}

fn quoted(chars: &mut impl Iterator<Item = char>, quote: char) -> String {
    let mut text = String::new();
    let mut escaped = false;
    for character in chars {
        if quote == '"' && escaped {
            escaped = false;
        } else if quote == '"' && character == '\\' {
            escaped = true;
        } else if character == quote {
            break;
        }
        text.push(character);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasons(text: &str) -> Vec<(String, usize, bool)> {
        exclude_entries(text)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| (entry.value, entry.line, entry.has_reason))
            .collect()
    }

    #[test]
    fn a_comment_on_the_line_or_above_is_a_reason() {
        let text = "test_tool = \"nextest\"\nexclude_re = [\n  # logging only\n  \"impl Display\",\n  \"<impl Drop>\",  # drop order is not observable\n  \"replace main\",\n  \"replace run\",  # covered by e2e\n  \"replace stop\",\n]\n";
        assert_eq!(
            reasons(text),
            vec![
                ("impl Display".to_owned(), 4, true),
                ("<impl Drop>".to_owned(), 5, true),
                ("replace main".to_owned(), 6, false),
                ("replace run".to_owned(), 7, true),
                ("replace stop".to_owned(), 8, false),
            ]
        );
    }

    #[test]
    fn brackets_inside_patterns_do_not_end_the_array() {
        let text =
            "# generated code\nexclude_globs = [\"src/gen/[a-z]*.rs\"]\nexclude_re = ['fn x\\[']\n";
        assert_eq!(
            reasons(text),
            vec![
                ("fn x\\[".to_owned(), 3, false),
                ("src/gen/[a-z]*.rs".to_owned(), 2, true),
            ]
        );
    }

    #[test]
    fn a_config_without_excludes_has_no_entries() {
        assert_eq!(reasons("test_tool = \"nextest\"\n"), Vec::new());
    }

    #[test]
    fn an_exclude_that_is_not_a_string_array_is_an_error() {
        assert!(exclude_entries("exclude_re = \"x\"\n").is_err());
    }
}
