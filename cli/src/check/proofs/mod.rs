mod artifacts;
mod calls;
mod caps;
mod headers;
mod model_lines;
mod source;
mod stale;
mod tree;

use std::{collections::BTreeSet, path::Path};

use anyhow::Result;

pub use self::stale::{GitHistory, History, drift as model_drift};

use self::{
    artifacts::{ArtifactParser, PlanIds},
    calls::CallFinder,
    headers::{HeaderParser, Proof},
    tree::Tree,
};
use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "proofs";
const PRODUCT_MANIFEST: &str = "baukit.toml";
const PRODUCT_TREE: &str = "backend";
const BAUKIT_TREE: &str = "rust";
const MODELS_DIR: &str = "models";
const TWIN_BLOCK: &str = "verus!";
const PROVER: &str = "cargo kani";
const PROVER_ADMIN: [&str; 2] = ["setup", "--version"];

/// Every proof has a header that names production code it really runs, every Verus twin has an
/// equivalence test, and a script or workflow runs `cargo kani` once a harness exists. A product
/// also stays under the caps of ADR 0027, which `[proofs.caps]` in `baukit.toml` may raise with a
/// reason. Every TLA+ model under `models/`, and in baukit every SMT check under
/// `deploy/platform/lint/policy-smt`, has a header that names the files it guards. The rule reads
/// source text and runs no prover.
pub struct Proofs;

impl Rule for Proofs {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let is_product = context.root.join(PRODUCT_MANIFEST).is_file();
        let directory = if is_product {
            PRODUCT_TREE
        } else {
            BAUKIT_TREE
        };
        let directory = context.root.join(directory);
        let parser = HeaderParser::new()?;
        let tree = Tree::load(context.root, &directory)?;
        let shown = |path: &str| relative(context.root, &directory.join(path));
        let (proofs, misplaced) = tree.collect(&parser);
        let mut findings: Vec<Finding> = misplaced
            .into_iter()
            .map(|error| {
                let finding = Finding::error(NAME, shown(&error.path), error.message);
                match error.line {
                    Some(line) => finding.at_line(line),
                    None => finding,
                }
            })
            .collect();
        let calls = CallFinder::new()?;
        for proof in &proofs {
            findings.extend(proof_findings(proof, &tree, &calls, &shown(&proof.path)));
        }
        let twins = twins(&tree);
        for twin in &twins {
            if let Some(message) = twin_error(twin, &proofs, &tree) {
                findings.push(Finding::error(NAME, shown(twin), message));
            }
        }
        let harnesses = proofs.iter().filter(|proof| proof.is_kani).count();
        if harnesses > 0 && !has_proof_lane(context.root)? {
            findings.push(Finding::error(
                NAME,
                ".",
                format!("no script or workflow runs `{PROVER}` for the {harnesses} Kani harnesses"),
            ));
        }
        let ids = if is_product {
            PlanIds::Optional
        } else {
            PlanIds::Required
        };
        findings.extend(artifact_findings(context.root, ids)?);
        if is_product {
            let fuzz_targets = tree
                .sources
                .values()
                .filter(|source| parser.is_fuzz_target(source))
                .count();
            let counts = caps::Counts {
                kani_harnesses: harnesses,
                verus_twins: twins.len(),
                fuzz_targets,
                tla_models: caps::tla_models(context.root, &context.root.join(MODELS_DIR))?,
            };
            findings.extend(caps::findings(&caps::read(context.root)?, &counts));
        }
        Ok(findings)
    }
}

fn proof_findings(proof: &Proof, tree: &Tree, calls: &CallFinder, path: &str) -> Vec<Finding> {
    let mut errors = tree.header_errors(proof);
    if proof.is_kani && errors.is_empty() {
        errors.extend(calls.missing(proof, tree).into_iter().map(|guard| {
            format!("`Guards: {guard}`, but neither the harness nor a helper in its file calls it")
        }));
    }
    errors
        .into_iter()
        .map(|error| {
            Finding::error(NAME, path, format!("{}: {error}", proof.name)).at_line(proof.line)
        })
        .collect()
}

fn artifact_findings(root: &Path, ids: PlanIds) -> Result<Vec<Finding>> {
    let parser = ArtifactParser::new()?;
    let mut findings = Vec::new();
    for artifact in parser.collect(root)? {
        for error in parser.errors(&artifact, root, ids)? {
            findings.push(Finding::error(NAME, &artifact.path, error));
        }
    }
    Ok(findings)
}

/// Files whose code sits in a `verus!` block.
fn twins(tree: &Tree) -> BTreeSet<&str> {
    tree.sources
        .iter()
        .filter(|(_, source)| source.code.contains(TWIN_BLOCK))
        .map(|(path, _)| path.as_str())
        .collect()
}

/// A twin carries a proof with a plan id. A Kani harness or test in a file that names the twin's
/// crate carries the same id.
fn twin_error(twin: &str, proofs: &[Proof], tree: &Tree) -> Option<String> {
    let twin_crate = tree.crate_of(twin)?;
    let ids: BTreeSet<&str> = proofs
        .iter()
        .filter(|proof| proof.path == twin)
        .filter_map(|proof| proof.plan_id.as_deref())
        .collect();
    if ids.is_empty() {
        return Some("a Verus twin without a proof that has a plan id".to_owned());
    }
    let compares = |proof: &Proof| {
        proof.path != twin
            && tree
                .sources
                .get(&proof.path)
                .is_some_and(|source| source.code.contains(twin_crate))
    };
    let untested: Vec<&str> = ids
        .into_iter()
        .filter(|id| {
            !proofs
                .iter()
                .any(|proof| proof.plan_id.as_deref() == Some(id) && compares(proof))
        })
        .collect();
    (!untested.is_empty()).then(|| {
        format!(
            "no equivalence test compares this Verus twin with production for {}",
            untested.join(", ")
        )
    })
}

fn has_proof_lane(root: &Path) -> Result<bool> {
    let workflows = root.join(".github/workflows");
    let scripts = root.join("scripts");
    for path in walk::files(root, |path| {
        path.starts_with(&workflows) || path.starts_with(&scripts)
    })? {
        if walk::read_text(&path)?.is_some_and(|text| text.lines().any(runs_prover)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn runs_prover(line: &str) -> bool {
    let is_comment = line.trim_start().starts_with('#');
    !is_comment
        && line.split_once(PROVER).is_some_and(|(_, arguments)| {
            !PROVER_ADMIN
                .iter()
                .any(|admin| arguments.trim_start().starts_with(admin))
        })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde::Deserialize;

    use super::*;

    const CASES: &str = include_str!("../../../../fixtures/proof-headers/cases.json");

    #[derive(Deserialize)]
    struct Case {
        name: String,
        files: std::collections::BTreeMap<String, String>,
        proofs: Vec<String>,
        errors: Vec<String>,
    }

    #[test]
    fn the_parser_agrees_with_the_shared_header_cases() -> Result<()> {
        let parser = HeaderParser::new()?;
        let artifacts = ArtifactParser::new()?;
        for case in serde_json::from_str::<Vec<Case>>(CASES)? {
            let root = tempfile::tempdir()?;
            for (path, text) in &case.files {
                let path = root.path().join(path);
                fs::create_dir_all(path.parent().unwrap_or(root.path()))?;
                fs::write(path, text)?;
            }
            let tree = Tree::load(root.path(), root.path())?;
            let (proofs, misplaced) = tree.collect(&parser);
            let names: Vec<String> = proofs.iter().map(describe).collect();
            let mut errors: Vec<String> = misplaced.iter().map(ToString::to_string).collect();
            for proof in &proofs {
                errors.extend(
                    tree.header_errors(proof)
                        .into_iter()
                        .map(|error| format!("{}: {}: {error}", proof.path, proof.name)),
                );
            }
            let mut names = names;
            for artifact in artifacts.collect(root.path())? {
                let plan_id = artifact.plan_id.as_deref().unwrap_or("-");
                names.push(format!("{plan_id} {}", artifact.path));
                errors.extend(
                    artifacts
                        .errors(&artifact, root.path(), PlanIds::Required)?
                        .into_iter()
                        .map(|error| format!("{}: {error}", artifact.path)),
                );
            }
            assert_eq!(names, case.proofs, "{}", case.name);
            assert_eq!(errors, case.errors, "{}", case.name);
        }
        Ok(())
    }

    fn describe(proof: &Proof) -> String {
        let plan_id = proof.plan_id.as_deref().unwrap_or("-");
        let bounds = proof.bounds.as_deref().unwrap_or("-");
        format!("{plan_id} {} [{bounds}]", proof.name)
    }
}
