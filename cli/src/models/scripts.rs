//! The TLC scripts of `models/`. Baukit runs its own files. A product has no copy of them, so the
//! CLI writes the embedded ones to a scratch directory laid out like baukit, with the product's
//! models on top.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};
use include_dir::Dir;
use tempfile::TempDir;

use crate::embedded::MODELS;
use crate::tools::{Fetch, TLA2TOOLS, ToolPin, host_platform, install};

pub(super) const CHECK_SCRIPT: &str = "check.sh";
pub(super) const TRACE_SCRIPT: &str = "trace-check.sh";
const JAR_VARIABLE: &str = "TLA2TOOLS_JAR";
const SPEC_EXTENSIONS: [&str; 3] = ["tla", "cfg", "project"];
/// Directories under `models/` that hold no model.
const NOT_MODELS: [&str; 2] = ["lib", "smoke"];

/// The directory of a model that holds its golden traces.
const TRACES: &str = "traces";

const TRACE_CONVERTER: &str = include_str!("../../../scripts/trace_to_tla.py");

/// Where the TLC jar comes from: `fetch` downloads it into `<tools>/bin/tla2tools`.
#[derive(Debug)]
pub struct TlcSource<'a, F> {
    pub tools: &'a Path,
    pub fetch: &'a F,
}

/// Which model specs a scratch workspace holds besides the product's own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BaukitSpecs {
    Leave,
    /// A product's run also traces the baukit crates it uses, such as `JobLease`.
    Include,
}

/// A `models/` directory whose scripts can run.
pub(super) struct Workspace {
    models: PathBuf,
    jar: PathBuf,
    _scratch: Option<TempDir>,
}

impl Workspace {
    /// Uses `models` itself when it ships `script`, else a scratch copy. `TLA2TOOLS_JAR` from the
    /// environment wins over the pinned jar.
    pub(super) fn open<F: Fetch>(
        models: &Path,
        script: &str,
        specs: BaukitSpecs,
        tlc: &TlcSource<'_, F>,
    ) -> Result<Self> {
        let jar = match env::var_os(JAR_VARIABLE) {
            Some(jar) => PathBuf::from(jar),
            None => install(
                &ToolPin::embedded(TLA2TOOLS)?,
                &host_platform()?,
                tlc.tools,
                tlc.fetch,
            )?,
        };
        let jar =
            std::path::absolute(&jar).with_context(|| format!("resolve {}", jar.display()))?;
        if models.join(script).is_file() {
            return Ok(Self {
                models: models.to_path_buf(),
                jar,
                _scratch: None,
            });
        }
        let scratch = tempfile::tempdir().context("create a scratch directory for the models")?;
        let root = scratch.path().join("models");
        write(
            &scratch.path().join("scripts/trace_to_tla.py"),
            TRACE_CONVERTER.as_bytes(),
        )?;
        write_embedded(&MODELS, &root, specs)?;
        for name in model_names(models)? {
            let target = root.join(&name);
            if target.exists() {
                fs::remove_dir_all(&target)
                    .with_context(|| format!("remove {}", target.display()))?;
            }
            copy_tree(&models.join(&name), &target)?;
        }
        if specs == BaukitSpecs::Include {
            for name in borrowed_specs(models)? {
                copy_tree(
                    &models.join(&name).join(TRACES),
                    &root.join(&name).join(TRACES),
                )?;
            }
        }
        Ok(Self {
            models: root,
            jar,
            _scratch: Some(scratch),
        })
    }

    pub(super) fn models(&self) -> &Path {
        &self.models
    }

    pub(super) fn command(&self, script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .arg(self.models.join(script))
            .env(JAR_VARIABLE, &self.jar);
        command
    }
}

/// Whether baukit ships the spec `<name>/<name>.tla`.
#[must_use]
pub(crate) fn is_embedded_model(name: &str) -> bool {
    MODELS.get_file(format!("{name}/{name}.tla")).is_some()
}

/// Whether baukit ships the trace spec `<name>/<name>Trace.tla`.
pub(super) fn is_embedded_trace_spec(name: &str) -> bool {
    MODELS.get_file(format!("{name}/{name}Trace.tla")).is_some()
}

/// `models/protocols.toml` of baukit's own crates.
#[must_use]
pub(crate) fn embedded_register() -> &'static str {
    MODELS
        .get_file("protocols.toml")
        .and_then(include_dir::File::contents_utf8)
        .unwrap_or_default()
}

/// Directories under `models` that hold a spec or a config, without `lib` and `smoke`.
pub(super) fn model_names(models: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for name in model_folders(models)? {
        if holds_spec(&models.join(&name))? {
            names.push(name);
        }
    }
    Ok(names)
}

/// Directories under `models` with golden traces, also those without a spec of their own.
pub(super) fn golden_names(models: &Path) -> Result<Vec<String>> {
    let mut names = model_folders(models)?;
    names.retain(|name| models.join(name).join(TRACES).is_dir());
    Ok(names)
}

/// Directories with golden traces and no spec, for which baukit ships the trace spec.
fn borrowed_specs(models: &Path) -> Result<Vec<String>> {
    let own = model_names(models)?;
    let mut names = golden_names(models)?;
    names.retain(|name| !own.contains(name) && is_embedded_trace_spec(name));
    Ok(names)
}

fn model_folders(models: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(models) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("read {}", models.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("read {}", models.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() && !NOT_MODELS.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

fn holds_spec(directory: &Path) -> Result<bool> {
    for entry in fs::read_dir(directory).with_context(|| format!("read {}", directory.display()))? {
        let path = entry
            .with_context(|| format!("read {}", directory.display()))?
            .path();
        let extension = path.extension().and_then(|extension| extension.to_str());
        if matches!(extension, Some("tla" | "cfg")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Writes the scripts, `lib/` and, when asked, the specs of baukit's models. Golden traces and
/// docs stay out.
fn write_embedded(directory: &Dir<'_>, root: &Path, specs: BaukitSpecs) -> Result<()> {
    for file in directory.files() {
        let path = file.path();
        let extension = path.extension().and_then(|extension| extension.to_str());
        let wanted = if path.starts_with("lib") || extension == Some("sh") {
            true
        } else {
            specs == BaukitSpecs::Include
                && extension.is_some_and(|extension| SPEC_EXTENSIONS.contains(&extension))
        };
        if wanted {
            write(&root.join(path), file.contents())?;
        }
    }
    for child in directory.dirs() {
        write_embedded(child, root, specs)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).with_context(|| format!("create {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("read {}", from.display()))? {
        let entry = entry.with_context(|| format!("read {}", from.display()))?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .with_context(|| format!("copy {}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn write(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    fs::write(path, contents).with_context(|| format!("write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_skip_files_lib_smoke_and_directories_without_a_spec() -> Result<()> {
        let models = tempfile::tempdir()?;
        for file in [
            "Payment/Payment.tla",
            "lib/Common.tla",
            "smoke/Smoke.tla",
            "Inbox/Inbox.cfg",
            "diagrams/flow.svg",
        ] {
            write(&models.path().join(file), b"")?;
        }
        fs::write(models.path().join("README.md"), "# Models\n")?;
        assert_eq!(model_names(models.path())?, ["Inbox", "Payment"]);
        Ok(())
    }

    #[test]
    fn a_missing_models_directory_has_no_models() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert!(model_names(&root.path().join("models"))?.is_empty());
        Ok(())
    }
}
