//! The model check scripts a product runs. Baukit keeps them in `models/`; a product has no copy,
//! so the CLI writes the embedded ones to a scratch directory and points them at the product's
//! `models/` and the pinned TLC jar.

use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use tempfile::TempDir;

use super::tlc::{Fetch, ToolPin, host_platform, install};

pub(super) const CHECK_SCRIPT: &str = "check.sh";
pub(super) const TRACE_SCRIPT: &str = "trace-check.sh";

const EMBEDDED: &[(&str, &str)] = &[
    (CHECK_SCRIPT, include_str!("../../../models/check.sh")),
    (TRACE_SCRIPT, include_str!("../../../models/trace-check.sh")),
    (
        "lib/BaukitTrace.tla",
        include_str!("../../../models/lib/BaukitTrace.tla"),
    ),
    (
        "trace_to_tla.py",
        include_str!("../../../scripts/trace_to_tla.py"),
    ),
];

/// Where the TLC jar comes from when the embedded scripts run.
pub struct TlcSource<'a, F> {
    /// Install root; the jar lands in `<tools>/bin/tla2tools`.
    pub tools: &'a Path,
    pub fetch: &'a F,
}

/// A script ready to run: its path, the environment it needs, and the scratch directory that
/// holds it, which must live until the script exits.
pub(super) struct Prepared {
    pub script: PathBuf,
    pub envs: Vec<(&'static str, OsString)>,
    _scratch: Option<TempDir>,
}

/// Uses `models/<name>` when the repository ships it, as baukit does. Otherwise writes the
/// embedded scripts and sets `BAUKIT_MODELS_DIR`, `BAUKIT_TRACE_LIB`, `BAUKIT_TRACE_CONVERTER`
/// and `TLA2TOOLS_JAR`. A `TLA2TOOLS_JAR` from the caller's environment wins over the pin.
pub(super) fn prepare<F: Fetch>(
    models: &Path,
    name: &str,
    tlc: &TlcSource<'_, F>,
) -> Result<Prepared> {
    let local = models.join(name);
    if local.is_file() {
        return Ok(Prepared {
            script: local,
            envs: Vec::new(),
            _scratch: None,
        });
    }
    let jar = match env::var_os("TLA2TOOLS_JAR") {
        Some(jar) => PathBuf::from(jar),
        None => install(
            &ToolPin::tla2tools()?,
            &host_platform()?,
            tlc.tools,
            tlc.fetch,
        )?,
    };
    let scratch =
        tempfile::tempdir().context("create a scratch directory for the model scripts")?;
    for (path, text) in EMBEDDED {
        let target = scratch.path().join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        }
        fs::write(&target, text).with_context(|| format!("write {}", target.display()))?;
    }
    let models =
        std::path::absolute(models).with_context(|| format!("resolve {}", models.display()))?;
    Ok(Prepared {
        script: scratch.path().join(name),
        envs: vec![
            ("BAUKIT_MODELS_DIR", models.into_os_string()),
            (
                "BAUKIT_TRACE_LIB",
                scratch.path().join("lib").into_os_string(),
            ),
            (
                "BAUKIT_TRACE_CONVERTER",
                scratch.path().join("trace_to_tla.py").into_os_string(),
            ),
            ("TLA2TOOLS_JAR", std::path::absolute(&jar)?.into_os_string()),
        ],
        _scratch: Some(scratch),
    })
}
