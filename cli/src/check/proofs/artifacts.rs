use std::{fs, path::Path};

use anyhow::{Context, Result};
use regex::Regex;

use super::{caps::DECLARES_VARIABLES, headers::Mutant, model_lines::ModelLines, source::Scanner};

const MODELS_DIR: &str = "models";
const MODEL_LIBRARY: &str = "lib";
const TRACE_SPEC: &str = "Trace.tla";
const SMT_DIR: &str = "deploy/platform/lint/policy-smt";
const MUTANT_LINE: &str = "Mutant: ";

/// A TLA+ model or an SMT check, with the header that names the code it guards by repo path.
/// The grammar is `Artifact` in `scripts/proof_headers.py`, and `ModelLines` for the lines only a
/// model has.
#[derive(Debug)]
pub struct Artifact {
    pub path: String,
    pub plan_id: Option<String>,
    pub guards: Vec<String>,
    pub mutants: Vec<Mutant>,
    /// The configs named by `with Config` at the end of a `Mutant:` line of a model.
    pub mutant_configs: Vec<String>,
    pub malformed: Vec<String>,
    /// The commit named by `Synced: <sha>`: the model last matched the guarded code there.
    pub synced: Option<String>,
    pub omissions: Vec<Omission>,
}

/// A function of the guarded protocol that the model leaves out on purpose.
#[derive(Debug)]
pub struct Omission {
    pub path: String,
    pub function: String,
}

/// Baukit numbers its models and checks. A product does not.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlanIds {
    Required,
    Optional,
}

pub struct ArtifactParser {
    plan_id: Regex,
    directive: Regex,
    guards: Regex,
    mutant: Regex,
    tla_comment: Regex,
    docstring: Regex,
    synced: Regex,
    declares_variables: Regex,
    model_lines: ModelLines,
    scanner: Scanner,
}

impl ArtifactParser {
    pub fn new() -> Result<Self> {
        Ok(Self {
            plan_id: Regex::new(r"^(?P<id>[MS]-\d{2,})\b")?,
            directive: Regex::new(r"\b(?:Guards?|Mutants?):")?,
            guards: Regex::new(r"^Guards: (?P<path>[\w.-]+(?:/[\w.-]+)*)$")?,
            mutant: Regex::new(
                r"^Mutant: (?P<file>[\w.-]+(?:/[\w.-]+)*): `(?P<old>[^`]+)` -> `(?P<new>[^`]*)`(?: with (?P<config>[\w.-]+))?$",
            )?,
            tla_comment: Regex::new(r"^\s*\\\*\s?(?P<text>.*)$")?,
            docstring: Regex::new(r#"\A(?:#[^\n]*\n)*"""(?P<body>(?s:.*?))""""#)?,
            synced: Regex::new(r"^Synced: (?P<sha>[0-9a-f]{7,40})$")?,
            declares_variables: Regex::new(DECLARES_VARIABLES)?,
            model_lines: ModelLines::new()?,
            scanner: Scanner::new()?,
        })
    }

    /// The models in `models/<Name>/` and the checks in `deploy/platform/lint/policy-smt`.
    pub fn collect(&self, root: &Path) -> Result<Vec<Artifact>> {
        let mut artifacts = Vec::new();
        for directory in sorted_entries(&root.join(MODELS_DIR))? {
            if directory.ends_with(MODEL_LIBRARY) {
                continue;
            }
            for module in sorted_entries(&directory)? {
                if self.is_model(&directory, &module)? {
                    artifacts.push(self.artifact(root, &module)?);
                }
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

    /// `<Name>/<Name>.tla`, and every other module of the directory that declares variables. Trace
    /// specs are no models.
    fn is_model(&self, directory: &Path, module: &Path) -> Result<bool> {
        let Some(name) = module.file_name().and_then(|name| name.to_str()) else {
            return Ok(false);
        };
        if !name.ends_with(".tla") || name.ends_with(TRACE_SPEC) || !module.is_file() {
            return Ok(false);
        }
        Ok(module.file_stem() == directory.file_name()
            || self.declares_variables.is_match(&read(module)?))
    }

    fn artifact(&self, root: &Path, path: &Path) -> Result<Artifact> {
        let lines = self.header_lines(path, &read(path)?);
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
            mutant_configs: Vec::new(),
            malformed: Vec::new(),
            synced: lines.iter().find_map(|line| {
                self.synced
                    .captures(line)
                    .and_then(|found| group(&found, "sha"))
            }),
            omissions: Vec::new(),
        };
        let is_model = is_tla(path);
        for line in &lines {
            if is_model && self.model_lines.claims(line) {
                if !self.model_lines.accepts(line) {
                    artifact.malformed.push(line.clone());
                }
                artifact.omissions.extend(self.model_lines.omission(line));
                continue;
            }
            if !self.directive.is_match(line) {
                continue;
            }
            if let Some(found) = self.guards.captures(line) {
                artifact.guards.extend(group(&found, "path"));
            } else if let Some(found) = self.mutant.captures(line) {
                artifact.mutant_configs.extend(group(&found, "config"));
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
        if is_tla(path) {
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
    pub fn errors(&self, artifact: &Artifact, root: &Path, ids: PlanIds) -> Result<Vec<String>> {
        let mut errors: Vec<String> = artifact
            .malformed
            .iter()
            .map(|line| format!("malformed header line `{line}`"))
            .collect();
        if ids == PlanIds::Required && artifact.plan_id.is_none() {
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
        errors.extend(
            artifact
                .mutant_configs
                .iter()
                .filter(|config| !names_config(&root.join(&artifact.path), config))
                .map(|config| format!("`with {config}` names no config of the model")),
        );
        for omission in &artifact.omissions {
            errors.extend(self.omission_error(omission, root)?);
        }
        Ok(errors)
    }

    fn omission_error(&self, omission: &Omission, root: &Path) -> Result<Option<String>> {
        let Omission { path, function } = omission;
        let file = root.join(path);
        if !file.is_file() {
            return Ok(Some(format!("`Omits: {path}::{function}` names no file")));
        }
        let text = read(&file)?;
        let is_defined = if file.extension().is_some_and(|extension| extension == "rs") {
            let source = self.scanner.scan(text);
            source.functions.iter().any(|found| found.name == *function)
        } else {
            Regex::new(&format!(r"\b{function}\b"))?.is_match(&text)
        };
        Ok((!is_defined).then(|| format!("`Omits: {path}::{function}` names no function")))
    }
}

fn names_config(model: &Path, config: &str) -> bool {
    is_tla(model) && model.with_file_name(format!("{config}.cfg")).is_file()
}

fn mutant_error(mutant: &Mutant, root: &Path) -> Result<Option<String>> {
    if mutant.old == mutant.new {
        return Ok(Some(format!("mutant `{}` changes nothing", mutant.old)));
    }
    let path = root.join(&mutant.file);
    if !path.is_file() {
        return Ok(Some(format!("`Mutant: {}` names no file", mutant.file)));
    }
    let text = read(&path)?;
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

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn is_tla(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "tla")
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
