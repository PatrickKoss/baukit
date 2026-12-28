//! `models/verify.toml`: the paired tests `baukit models verify` runs.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub(super) const DECLARATION: &str = "verify.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Declaration {
    #[serde(default)]
    pub paired: Vec<PairedTest>,
}

/// A test that drives production code and writes `model`'s traces under `BAUKIT_TRACE_DIR`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct PairedTest {
    pub model: String,
    /// Program and arguments, run in the repository root.
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub runs: RunUnit,
    pub mutant: Option<CodeMutant>,
}

/// What one run of the protocol is on disk.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum RunUnit {
    /// Every trace file is a run of its own.
    #[default]
    File,
    /// The files of one directory come from several processes of one run and are merged.
    Directory,
}

/// A bug to plant in production code; the traces it leads to must be rejected.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct CodeMutant {
    pub file: String,
    pub old: String,
    pub new: String,
}

impl PairedTest {
    pub(super) fn shown(&self) -> String {
        self.command.join(" ")
    }
}

impl Declaration {
    /// Reads `<models>/verify.toml`, or an empty declaration when there is none.
    pub(super) fn read(models: &Path) -> Result<Self> {
        let path = models.join(DECLARATION);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let declaration: Self =
            toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        for paired in &declaration.paired {
            if paired.command.is_empty() {
                bail!(
                    "{}: the paired test of {} has no command",
                    path.display(),
                    paired.model
                );
            }
        }
        Ok(declaration)
    }
}
