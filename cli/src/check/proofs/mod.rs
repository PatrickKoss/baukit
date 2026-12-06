mod calls;
mod headers;
mod source;
mod tree;

use std::{collections::BTreeSet, path::Path};

use anyhow::Result;

use self::{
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

/// The most a product may keep of each kind (ADR 0027). A product cannot raise them.
const KANI_HARNESS_CAP: usize = 8;
const TWIN_CAP: usize = 2;
const FUZZ_TARGET_CAP: usize = 6;
const MODEL_CAP: usize = 2;

/// Every proof has a header that names production code it really runs, every Verus twin has an
/// equivalence test, and a script or workflow runs `cargo kani` once a harness exists. A product
/// also stays under the caps of ADR 0027. The rule reads source text and runs no prover.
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
        if is_product {
            let fuzz_targets = tree
                .sources
                .values()
                .filter(|source| parser.is_fuzz_target(source))
                .count();
            findings.extend(cap_findings(&[
                ("Kani harnesses", harnesses, KANI_HARNESS_CAP),
                ("Verus twins", twins.len(), TWIN_CAP),
                ("fuzz targets", fuzz_targets, FUZZ_TARGET_CAP),
                ("TLA+ models", models(context.root)?, MODEL_CAP),
            ]));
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

fn models(root: &Path) -> Result<usize> {
    let models = root.join(MODELS_DIR);
    let specs = walk::files_under(root, &models, |path| {
        path.extension().is_some_and(|extension| extension == "tla")
    })?;
    Ok(specs
        .iter()
        .filter_map(|path| path.parent())
        .collect::<BTreeSet<_>>()
        .len())
}

fn cap_findings(counts: &[(&str, usize, usize)]) -> Vec<Finding> {
    counts
        .iter()
        .filter(|(_, count, cap)| count > cap)
        .map(|(kind, count, cap)| {
            Finding::error(
                NAME,
                PRODUCT_MANIFEST,
                format!("{count} {kind}, at most {cap} are allowed: merge two or delete the least useful"),
            )
        })
        .collect()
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
