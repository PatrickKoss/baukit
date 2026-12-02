use std::{fs, io};

use anyhow::{Context, Result};

use super::{CheckContext, Finding, Rule};
use crate::continuity::{ContinuityManifest, default_section};

const NAME: &str = "continuity";
const MANIFEST: &str = "baukit.toml";
const SECTION: &str = "continuity";

/// A product with a backend runs PostgreSQL, so its `baukit.toml` states the recovery objectives
/// the restore drill and failover test measure against, as valid `[continuity] rto` and `rpo`.
pub struct Continuity;

impl Rule for Continuity {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let path = context.root.join(MANIFEST);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let manifest: toml::Table =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        Ok(problem(&manifest)
            .map(|message| Finding::error(NAME, MANIFEST, message))
            .into_iter()
            .collect())
    }
}

fn problem(manifest: &toml::Table) -> Option<String> {
    let Some(section) = manifest.get(SECTION) else {
        return runs_postgres(manifest).then(|| {
            format!(
                "the backend runs PostgreSQL but `[{SECTION}]` is missing; add recovery objectives:\n{}",
                default_section().trim()
            )
        });
    };
    let parsed = section
        .clone()
        .try_into::<ContinuityManifest>()
        .map_err(anyhow::Error::from)
        .and_then(|continuity| continuity.validate());
    parsed
        .err()
        .map(|error| format!("invalid `[{SECTION}]`: {error:#}"))
}

fn runs_postgres(manifest: &toml::Table) -> bool {
    manifest
        .get("capabilities")
        .and_then(toml::Value::as_table)
        .and_then(|capabilities| capabilities.get("backend"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}
