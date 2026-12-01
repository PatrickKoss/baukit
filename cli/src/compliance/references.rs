//! Resolves `enforced_by` entries against the repository.

use std::{
    fs, io,
    path::{Component, Path},
};

use anyhow::{Context, Result};
use regex::Regex;

use super::catalog::Enforcement;

/// Gate scripts whose `step_<name>()` functions define the step names a control may cite.
pub const GATE_SCRIPTS: [&str; 2] = ["scripts/ci-gate.sh", "scripts/quality-gate.sh"];

/// Why `enforcement` does not resolve under `root`, or `None` when it does.
///
/// # Errors
///
/// Returns an error when a file exists but cannot be read.
pub fn missing(root: &Path, enforcement: &Enforcement) -> Result<Option<String>> {
    match enforcement {
        Enforcement::File { file } => Ok(missing_file(root, file)),
        Enforcement::Test { test, name } => missing_test(root, test, name),
        Enforcement::Step { step } => missing_step(root, step),
    }
}

fn outside_repository(path: &str) -> bool {
    let path = Path::new(path);
    path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
}

fn missing_file(root: &Path, file: &str) -> Option<String> {
    if outside_repository(file) {
        return Some(format!(
            "`{file}` must be a relative path inside the repository"
        ));
    }
    (!root.join(file).exists()).then(|| format!("file `{file}` does not exist"))
}

/// Reads `path`, or `None` when it does not exist.
///
/// # Errors
///
/// Returns an error when the file exists but cannot be read.
pub fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn missing_test(root: &Path, test: &str, name: &str) -> Result<Option<String>> {
    if let Some(problem) = missing_file(root, test) {
        return Ok(Some(problem));
    }
    let Some(text) = read_optional(&root.join(test))? else {
        return Ok(Some(format!("file `{test}` does not exist")));
    };
    let escaped = regex::escape(name);
    let definition = Regex::new(&format!(
        r#"(\b(fn|def)\s+{escaped}\b)|((test|it|name:)\s*\(?\s*["']{escaped}["'])"#
    ))?;
    Ok((!definition.is_match(&text)).then(|| format!("`{test}` defines no test `{name}`")))
}

fn missing_step(root: &Path, step: &str) -> Result<Option<String>> {
    let function = format!("step_{}()", step.replace('-', "_"));
    for script in GATE_SCRIPTS {
        let Some(text) = read_optional(&root.join(script))? else {
            continue;
        };
        if text
            .lines()
            .any(|line| line.trim_start().starts_with(&function))
        {
            return Ok(None);
        }
    }
    Ok(Some(format!(
        "no gate script defines step `{step}` ({function} in {})",
        GATE_SCRIPTS.join(" or ")
    )))
}
