//! `baukit models check`: model-check every TLA+ model under `models/` with the pinned TLC.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

use super::{
    CollectReport,
    scripts::{CHECK_SCRIPT, TlcSource, prepare},
    tlc::Fetch,
};

/// Directories under `models/` that hold no model.
const NOT_MODELS: [&str; 2] = ["lib", "smoke"];

/// Inputs of one check run.
#[derive(Clone, Debug)]
pub struct ModelCheckRequest {
    /// The `models/` directory.
    pub models: PathBuf,
    /// Models to check by name; empty checks all.
    pub names: Vec<String>,
    /// Install root for the pinned TLC jar.
    pub tools: PathBuf,
}

/// Runs `check.sh` over the models. Without a model directory it does nothing, so a product
/// whose `models/` holds only its README passes without Java or TLC.
///
/// # Errors
///
/// Returns an error when TLC cannot be installed or the script cannot start. A model with the
/// wrong verdict is a finding in the report, not an error.
pub fn check<F: Fetch>(request: &ModelCheckRequest, fetch: &F) -> Result<CollectReport> {
    if request.names.is_empty() && model_names(&request.models)?.is_empty() {
        return Ok(CollectReport {
            lines: vec![format!(
                "no models under {}; nothing to check",
                request.models.display()
            )],
            failed: false,
        });
    }
    let tlc = TlcSource {
        tools: &request.tools,
        fetch,
    };
    let prepared = prepare(&request.models, CHECK_SCRIPT, &tlc)?;
    let output = Command::new("sh")
        .arg(&prepared.script)
        .args(&request.names)
        .envs(prepared.envs.iter().map(|(key, value)| (key, value)))
        .output()
        .with_context(|| format!("could not run {}", prepared.script.display()))?;
    let mut lines: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && !stderr.trim().is_empty() {
        lines.push(stderr.trim().to_owned());
    }
    Ok(CollectReport {
        lines,
        failed: !output.status.success(),
    })
}

/// Model directory names under `models`, without `lib` and `smoke`.
fn model_names(models: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(models) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("read {}", models.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("read {}", models.display()))?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !NOT_MODELS.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_skip_files_lib_and_smoke() -> Result<()> {
        let models = tempfile::tempdir()?;
        for dir in ["Payment", "lib", "smoke", "Inbox"] {
            fs::create_dir(models.path().join(dir))?;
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
