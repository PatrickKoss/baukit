use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};
use regex::Regex;

use super::super::{Finding, walk};
use crate::manifest::ProofCaps;

const NAME: &str = "proofs";
const MANIFEST: &str = "baukit.toml";
pub const DECLARES_VARIABLES: &str = r"(?m)^\s*VARIABLES?\b";
const SECTION: &str = "proofs";

/// How many proofs of each kind a product holds.
pub struct Counts {
    pub kani_harnesses: usize,
    pub verus_twins: usize,
    pub fuzz_targets: usize,
    pub tla_models: usize,
}

/// Reads `[proofs.caps]` from the product manifest, or the defaults when it has none.
pub fn read(root: &Path) -> Result<ProofCaps> {
    let path = root.join(MANIFEST);
    let source = match fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ProofCaps::default());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let manifest: toml::Table =
        toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
    let Some(section) = manifest.get(SECTION) else {
        return Ok(ProofCaps::default());
    };
    let proofs = section
        .clone()
        .try_into::<crate::manifest::ProofsManifest>()
        .with_context(|| format!("invalid `[proofs]` in {}", path.display()))?;
    Ok(proofs.caps)
}

/// Errors for a count over its cap and for a raised cap without a reason, and a note naming
/// each raised cap with its reason.
pub fn findings(caps: &ProofCaps, counts: &Counts) -> Vec<Finding> {
    let defaults = ProofCaps::default();
    let reason = caps
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    let rows = [
        (
            "kani_harnesses",
            "Kani harnesses",
            counts.kani_harnesses,
            caps.kani_harnesses,
            defaults.kani_harnesses,
        ),
        (
            "verus_twins",
            "Verus twins",
            counts.verus_twins,
            caps.verus_twins,
            defaults.verus_twins,
        ),
        (
            "fuzz_targets",
            "fuzz targets",
            counts.fuzz_targets,
            caps.fuzz_targets,
            defaults.fuzz_targets,
        ),
        (
            "tla_models",
            "TLA+ models",
            counts.tla_models,
            caps.tla_models,
            defaults.tla_models,
        ),
    ];
    let mut findings = Vec::new();
    for (key, kind, count, cap, default) in rows {
        let raised = cap > default;
        match (raised, reason) {
            (true, None) => findings.push(Finding::error(
                NAME,
                MANIFEST,
                format!(
                    "`[proofs.caps] {key} = {cap}` raises the default of {default} without a `reason`"
                ),
            )),
            (true, Some(reason)) => findings.push(Finding::note(
                NAME,
                MANIFEST,
                format!("`[proofs.caps] {key} = {cap}` (default {default}): {reason}"),
            )),
            (false, _) => {}
        }
        if count > cap {
            findings.push(Finding::error(
                NAME,
                MANIFEST,
                format!(
                    "{count} {kind}, at most {cap} are allowed by `[proofs.caps] {key}`: merge two or delete the least useful"
                ),
            ));
        }
    }
    findings
}

/// Counts the protocol models under `directory`. A model is a TLA+ module that declares
/// variables and neither extends nor instances another such module, so trace specs and modules
/// that bundle several protocols do not hide the protocols they hold.
pub fn tla_models(root: &Path, directory: &Path) -> Result<usize> {
    let specs = walk::files_under(root, directory, |path| {
        path.extension().is_some_and(|extension| extension == "tla")
    })?;
    let declares = Regex::new(DECLARES_VARIABLES)?;
    let uses = Regex::new(r"\b(?:EXTENDS|INSTANCE)\b([^\n]*)")?;
    let word = Regex::new(r"[A-Za-z_]\w*")?;
    let mut modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in specs {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        if !declares.is_match(&text) {
            continue;
        }
        let Some(stem) = path.file_stem() else {
            continue;
        };
        let used = uses
            .captures_iter(&text)
            .filter_map(|captures| captures.get(1))
            .flat_map(|names| word.find_iter(names.as_str()))
            .map(|name| name.as_str().to_owned())
            .collect();
        modules.insert(stem.to_string_lossy().into_owned(), used);
    }
    Ok(modules
        .iter()
        .filter(|(name, used)| {
            !used
                .iter()
                .any(|other| other != *name && modules.contains_key(other))
        })
        .count())
}
