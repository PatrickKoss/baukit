use std::{fs, path::Path};

use anyhow::{Context, Result};
use regex::Regex;

use super::headers::Mutant;

const MODELS_DIR: &str = "models";
const SMT_DIR: &str = "deploy/platform/lint/policy-smt";
const MUTANT_LINE: &str = "Mutant: ";

/// A TLA+ model or an SMT check, with the header that names the code it guards by repo path.
/// The grammar is `Artifact` in `scripts/proof_headers.py`.
#[derive(Debug)]
pub struct Artifact {
    pub path: String,
    pub plan_id: Option<String>,
    pub guards: Vec<String>,
    pub mutants: Vec<Mutant>,
    pub malformed: Vec<String>,
    /// The commit named by `Synced: <sha>`: the model last matched the guarded code there.
    pub synced: Option<String>,
}

pub struct ArtifactParser {
    plan_id: Regex,
    directive: Regex,
    guards: Regex,
    mutant: Regex,
    tla_comment: Regex,
    docstring: Regex,
    synced: Regex,
}

impl ArtifactParser {
    pub fn new() -> Result<Self> {
        Ok(Self {
            plan_id: Regex::new(r"^(?P<id>[MS]-\d{2,})\b")?,
            directive: Regex::new(r"\b(?:Guards?|Mutants?):")?,
            guards: Regex::new(r"^Guards: (?P<path>[\w.-]+(?:/[\w.-]+)*)$")?,
            mutant: Regex::new(
                r"^Mutant: (?P<file>[\w.-]+(?:/[\w.-]+)*): `(?P<old>[^`]+)` -> `(?P<new>[^`]*)`$",
            )?,
            tla_comment: Regex::new(r"^\s*\\\*\s?(?P<text>.*)$")?,
            docstring: Regex::new(r#"\A(?:#[^\n]*\n)*"""(?P<body>(?s:.*?))""""#)?,
            synced: Regex::new(r"^Synced: (?P<sha>[0-9a-f]{7,40})$")?,
        })
    }

    /// `models/<Name>/<Name>.tla` and the checks in `deploy/platform/lint/policy-smt`.
    pub fn collect(&self, root: &Path) -> Result<Vec<Artifact>> {
        let mut artifacts = Vec::new();
        for directory in sorted_entries(&root.join(MODELS_DIR))? {
            let Some(name) = directory.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let model = directory.join(format!("{name}.tla"));
            if model.is_file() {
                artifacts.push(self.artifact(root, &model)?);
            }
        }
        for check in sorted_entries(&root.join(SMT_DIR))? {
            let Some(name) = check.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.ends_with(".py") && !name.starts_with("test_") && check.is_file() {
                artifacts.push(self.artifact(root, &check)?);
            }
        }
        Ok(artifacts)
    }

    fn artifact(&self, root: &Path, path: &Path) -> Result<Artifact> {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let lines = self.header_lines(path, &text);
        let shown = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut artifact = Artifact {
            path: shown,
            plan_id: lines.iter().find_map(|line| {
                self.plan_id
                    .captures(line)
                    .and_then(|found| found.name("id"))
                    .map(|id| id.as_str().to_owned())
            }),
            guards: Vec::new(),
            mutants: Vec::new(),
            malformed: Vec::new(),
            synced: lines.iter().find_map(|line| {
                self.synced
                    .captures(line)
                    .and_then(|found| group(&found, "sha"))
            }),
        };
        for line in lines.iter().filter(|line| self.directive.is_match(line)) {
            if let Some(found) = self.guards.captures(line) {
                artifact.guards.extend(group(&found, "path"));
            } else if let Some(found) = self.mutant.captures(line) {
                artifact.mutants.push(Mutant {
                    file: group(&found, "file").unwrap_or_default(),
                    old: group(&found, "old").unwrap_or_default(),
                    new: group(&found, "new").unwrap_or_default(),
                });
            } else {
                artifact.malformed.push(line.clone());
            }
        }
        Ok(artifact)
    }

    fn header_lines(&self, path: &Path, text: &str) -> Vec<String> {
        if path.extension().is_some_and(|extension| extension == "tla") {
            return text
                .split('\n')
                .filter_map(|line| self.tla_comment.captures(line))
                .filter_map(|found| group(&found, "text"))
                .map(|line| line.trim().to_owned())
                .collect();
        }
        self.docstring
            .captures(text)
            .and_then(|found| found.name("body"))
            .map(|body| {
                body.as_str()
                    .split('\n')
                    .map(|line| line.trim().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The header errors of one artifact, without its path.
    pub fn errors(artifact: &Artifact, root: &Path) -> Result<Vec<String>> {
        let mut errors: Vec<String> = artifact
            .malformed
            .iter()
            .map(|line| format!("malformed header line `{line}`"))
            .collect();
        if artifact.plan_id.is_none() {
            errors.push("no plan id such as M-01 or S-01".to_owned());
        }
        if artifact.guards.is_empty() {
            errors.push("no `Guards:` line".to_owned());
        }
        if artifact.mutants.is_empty() {
            errors.push("no `Mutant:` line".to_owned());
        }
        errors.extend(
            artifact
                .guards
                .iter()
                .filter(|guard| !root.join(guard).exists())
                .map(|guard| format!("`Guards: {guard}` names no file")),
        );
        for mutant in &artifact.mutants {
            errors.extend(mutant_error(mutant, root)?);
        }
        Ok(errors)
    }
}

fn mutant_error(mutant: &Mutant, root: &Path) -> Result<Option<String>> {
    if mutant.old == mutant.new {
        return Ok(Some(format!("mutant `{}` changes nothing", mutant.old)));
    }
    let path = root.join(&mutant.file);
    if !path.is_file() {
        return Ok(Some(format!("`Mutant: {}` names no file", mutant.file)));
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let code: Vec<&str> = text
        .split('\n')
        .filter(|line| !line.contains(MUTANT_LINE))
        .collect();
    let count = code.join("\n").matches(mutant.old.as_str()).count();
    Ok((count != 1).then(|| {
        format!(
            "mutant text `{}` occurs {count} times in {}",
            mutant.old, mutant.file
        )
    }))
}

fn sorted_entries(directory: &Path) -> Result<Vec<std::path::PathBuf>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = fs::read_dir(directory)
        .with_context(|| format!("listing {}", directory.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort();
    Ok(entries)
}

fn group(found: &regex::Captures<'_>, name: &str) -> Option<String> {
    found.name(name).map(|value| value.as_str().to_owned())
}
