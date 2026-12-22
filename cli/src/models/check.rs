//! `baukit models check`: model-check every TLA+ model under `models/` with the pinned TLC.

use std::path::PathBuf;

use anyhow::{Context, Result};

use super::{
    CollectReport,
    scripts::{BaukitSpecs, CHECK_SCRIPT, TlcSource, Workspace, model_names},
};
use crate::tools::Fetch;

/// Inputs of one check run.
#[derive(Clone, Debug)]
pub struct ModelCheckRequest {
    /// The `models/` directory.
    pub models: PathBuf,
    /// Models to check by name; empty checks all.
    pub names: Vec<String>,
}

/// Runs `check.sh` over the models. Without a model directory it does nothing, so a product
/// whose `models/` holds only its README passes without Java or TLC.
///
/// # Errors
///
/// Returns an error when TLC cannot be installed or the script cannot start. A model with the
/// wrong verdict is a finding in the report, not an error.
pub fn check<F: Fetch>(
    request: &ModelCheckRequest,
    tlc: &TlcSource<'_, F>,
) -> Result<CollectReport> {
    if request.names.is_empty() && model_names(&request.models)?.is_empty() {
        return Ok(CollectReport {
            lines: vec![format!(
                "no models under {}; nothing to check",
                request.models.display()
            )],
            failed: false,
        });
    }
    let workspace = Workspace::open(&request.models, CHECK_SCRIPT, BaukitSpecs::Leave, tlc)?;
    let output = workspace
        .command(CHECK_SCRIPT)
        .args(&request.names)
        .output()
        .with_context(|| format!("could not run {CHECK_SCRIPT}"))?;
    let failed = !output.status.success();
    let mut lines: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    if failed {
        let stderr = String::from_utf8_lossy(&output.stderr);
        lines.extend(stderr.lines().map(str::to_owned));
    }
    Ok(CollectReport { lines, failed })
}
