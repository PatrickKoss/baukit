//! `models/protocols.toml`: which model and which test guard each protocol.

use std::{fs, io, path::Path};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{
    rust_source::{self, MODULE, TestState},
    writers::{Function, Writers},
};
use crate::models::is_embedded_model;

pub const REGISTER: &str = "models/protocols.toml";
const EMBEDDED_PREFIX: &str = "baukit:";
const TOOLS: [&str; 6] = [
    "fast-check",
    "kani",
    "loom",
    "proptest",
    "stateright",
    "verus",
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    #[serde(default, rename = "protocol")]
    pub protocols: Vec<Protocol>,
}

/// One `[[protocol]]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protocol {
    pub name: String,
    pub table: Option<String>,
    /// Steps of the protocol that the writer query cannot find, as `path#function`.
    #[serde(default)]
    pub functions: Vec<String>,
    pub model: Option<String>,
    pub tool: Option<String>,
    pub reason: Option<String>,
    pub test: Option<String>,
    /// The hash of the protocol's code. This check does not compare it.
    #[serde(rename = "code")]
    _code: Option<String>,
}

impl Register {
    /// The register of the repository at `root`, empty when it has none.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(REGISTER);
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("failed to read {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).with_context(|| format!("invalid {REGISTER}"))
    }

    pub fn has_table(&self, table: &str) -> bool {
        self.protocols
            .iter()
            .any(|protocol| protocol.table.as_deref() == Some(table))
    }

    pub fn has_function(&self, function: &Function) -> bool {
        let written = function.to_string();
        self.protocols
            .iter()
            .any(|protocol| protocol.functions.contains(&written))
    }

    /// What is wrong with each entry, with the entry's name.
    pub fn problems(&self, root: &Path, writers: &Writers) -> Result<Vec<(String, String)>> {
        let mut found = self.repeated();
        for protocol in &self.protocols {
            let mut problems = protocol.shape_problems();
            problems.extend(protocol.stale_table(writers));
            for function in &protocol.functions {
                problems.extend(function_problem(root, function)?);
            }
            problems.extend(protocol.model_problem(root));
            problems.extend(protocol.test_problem(root)?);
            found.extend(
                problems
                    .into_iter()
                    .map(|problem| (protocol.name.clone(), problem)),
            );
        }
        Ok(found)
    }

    fn repeated(&self) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for (index, protocol) in self.protocols.iter().enumerate() {
            let earlier = self.protocols.get(..index).unwrap_or_default();
            if earlier.iter().any(|other| other.name == protocol.name) {
                found.push((
                    protocol.name.clone(),
                    "two entries have this name; give each its own".to_owned(),
                ));
            }
            if let Some(table) = &protocol.table
                && let Some(other) = earlier
                    .iter()
                    .find(|other| other.table.as_ref() == Some(table))
            {
                found.push((
                    protocol.name.clone(),
                    format!(
                        "the table `{table}` is already in the entry `{}`; keep one of them",
                        other.name
                    ),
                ));
            }
            for (position, function) in protocol.functions.iter().enumerate() {
                let own = protocol.functions.get(..position).unwrap_or_default();
                let other = earlier
                    .iter()
                    .find(|other| other.functions.contains(function))
                    .or_else(|| own.contains(function).then_some(protocol));
                if let Some(other) = other {
                    found.push((
                        protocol.name.clone(),
                        format!(
                            "the function `{function}` is already in the entry `{}`; keep one of them",
                            other.name
                        ),
                    ));
                }
            }
        }
        found
    }
}

impl Protocol {
    fn shape_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.name.trim().is_empty() {
            problems.push("the entry has an empty name".to_owned());
        }
        if self.table.is_none() && self.functions.is_empty() {
            problems.push("the entry names neither a table nor functions".to_owned());
        }
        if self.model.is_some() == self.tool.is_some() {
            problems.push(
                "the entry needs either a `model` or a `tool` with a `reason`, not both".to_owned(),
            );
        }
        if let Some(tool) = &self.tool {
            if !TOOLS.contains(&tool.as_str()) {
                problems.push(format!(
                    "`{tool}` is no known tool; use one of {}",
                    TOOLS.join(", ")
                ));
            }
            if self
                .reason
                .as_ref()
                .is_none_or(|reason| reason.trim().is_empty())
            {
                problems.push("the `tool` has no `reason`; say why there is no model".to_owned());
            }
        }
        problems
    }

    fn stale_table(&self, writers: &Writers) -> Option<String> {
        let table = self.table.as_ref()?;
        if !is_table_name(table) {
            return Some(format!(
                "`{table}` is not the name of one table; add an entry per table"
            ));
        }
        (!writers.contains_key(table) && self.functions.is_empty()).then(|| {
            format!("no production function writes the table `{table}`; remove the entry or fix the name")
        })
    }

    fn model_problem(&self, root: &Path) -> Option<String> {
        let model = self.model.as_ref()?;
        if let Some(embedded) = model.strip_prefix(EMBEDDED_PREFIX) {
            return (!is_embedded_model(embedded))
                .then(|| format!("baukit has no model `{embedded}`"));
        }
        (!has_specification(&root.join("models"), model)).then(|| {
            let name = model.rsplit('/').next().unwrap_or(model);
            let directory = if model.contains('/') {
                format!("{model}.tla")
            } else {
                format!("{model}/{name}.tla")
            };
            format!("the model `{model}` does not exist; expected models/{directory}")
        })
    }

    fn test_problem(&self, root: &Path) -> Result<Option<String>> {
        let Some(test) = &self.test else {
            return Ok(Some(
                "the entry has no `test`; name the test that runs the production code, as `path#name`"
                    .to_owned(),
            ));
        };
        let Some((path, name)) = test.split_once('#').filter(|(_, name)| !name.is_empty()) else {
            return Ok(Some(format!(
                "the test `{test}` needs the form `path#name`"
            )));
        };
        let Some(text) = file_text(root, path)? else {
            return Ok(Some(format!("the test file `{path}` does not exist")));
        };
        if let Some(problem) = named_test_problem(path, name, &text)? {
            return Ok(Some(problem));
        }
        Ok(self
            .tool
            .as_ref()
            .filter(|tool| !text.contains(tool.as_str()))
            .map(|tool| format!("the test file `{path}` does not use `{tool}`")))
    }
}

fn is_table_name(table: &str) -> bool {
    !table.is_empty()
        && table
            .chars()
            .all(|character| character.is_alphanumeric() || "_.$".contains(character))
}

fn has_specification(models: &Path, model: &str) -> bool {
    match model.split('/').collect::<Vec<_>>().as_slice() {
        [name] if is_model_name(name) => models.join(name).join(format!("{name}.tla")).is_file(),
        [directory, name] if is_model_name(directory) && is_model_name(name) => {
            models.join(directory).join(format!("{name}.tla")).is_file()
        }
        _ => false,
    }
}

fn is_model_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn file_text(root: &Path, path: &str) -> Result<Option<String>> {
    let file = root.join(path);
    if !file.is_file() {
        return Ok(None);
    }
    fs::read_to_string(&file)
        .with_context(|| format!("failed to read {}", file.display()))
        .map(Some)
}

fn named_test_problem(path: &str, name: &str, text: &str) -> Result<Option<String>> {
    if !is_rust(path) {
        let is_title = ['"', '\'', '`']
            .iter()
            .any(|quote| text.contains(&format!("{quote}{name}{quote}")));
        return Ok(
            (!is_title).then(|| format!("the file `{path}` has no test with the title `{name}`"))
        );
    }
    let state = rust_source::test_state(text, name)
        .map_err(|error| anyhow::anyhow!("failed to read {path} as Rust: {error}"))?;
    Ok(match state {
        TestState::Runs => None,
        TestState::Missing => Some(format!("the file `{path}` has no test `{name}`")),
        TestState::NotATest => Some(format!("`{path}#{name}` is not a test")),
        TestState::IgnoredWithoutReason => Some(format!(
            "the test `{path}#{name}` is ignored without a reason"
        )),
    })
}

fn is_rust(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "rs")
}

fn function_problem(root: &Path, function: &str) -> Result<Option<String>> {
    let form = || format!("`{function}` does not name one function; write `path#function`");
    let Some((path, name)) = function.split_once('#') else {
        return Ok(Some(form()));
    };
    let is_identifier = !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_alphanumeric() || "_$".contains(character));
    if !is_identifier || path.contains('*') {
        return Ok(Some(form()));
    }
    let Some(text) = file_text(root, path)? else {
        return Ok(Some(format!(
            "the file of `{function}` does not exist; remove the function or fix the path"
        )));
    };
    let exists = if is_rust(path) {
        rust_source::read(Path::new(path), &text)
            .map_err(|error| anyhow::anyhow!("failed to read {path} as Rust: {error}"))?
            .units
            .iter()
            .any(|unit| unit.name == name)
    } else {
        name == MODULE || has_word(&text, name)
    };
    Ok((!exists).then(|| format!("`{path}` has no function `{name}`")))
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|character: char| !character.is_alphanumeric() && !"_$".contains(character))
        .any(|found| found == word)
}
