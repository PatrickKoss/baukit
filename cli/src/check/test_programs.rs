use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::Result;

use self::{modules::Compiled, targets::Package};
use super::{CheckContext, Finding, Rule, relative, walk};

mod modules;
mod targets;

const NAME: &str = "test-programs";
const MAX_TEST_PROGRAMS: usize = 10;
const TESTS: &str = "tests";

/// Warns about a crate with more than ten integration test programs, and fails on a file under
/// `tests/` that no program compiles.
///
/// Cargo links every `[[test]]` target and every file directly under `tests/` into its own
/// executable, and each one holds a copy of the crate's dependencies. One `tests/main.rs` with a
/// `mod` per file links once, but then nothing runs a file whose `mod` line is missing.
pub struct TestPrograms;

impl Rule for TestPrograms {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let root = walk::normalize(context.root);
        let manifests: Vec<PathBuf> = walk::files(context.root, |path| {
            walk::file_name(path) == targets::MANIFEST
        })?
        .iter()
        .map(|manifest| walk::normalize(manifest))
        .collect();
        let mut packages = Vec::new();
        for manifest in &manifests {
            packages.extend(Package::read(manifest)?);
        }
        let mut findings: Vec<Finding> = packages
            .iter()
            .filter(|package| package.test_programs > MAX_TEST_PROGRAMS)
            .map(|package| {
                Finding::note(
                    NAME,
                    relative(&root, &package.manifest),
                    format!(
                        "links {} integration test programs, more than {MAX_TEST_PROGRAMS}; \
                         declare the files as modules of one `tests/main.rs`",
                        package.test_programs
                    ),
                )
            })
            .collect();
        findings.extend(never_compiled(&root, &manifests, &packages)?);
        Ok(findings)
    }
}

fn never_compiled(
    root: &Path,
    manifests: &[PathBuf],
    packages: &[Package],
) -> Result<Vec<Finding>> {
    let test_directories: BTreeSet<&Path> = packages
        .iter()
        .flat_map(|package| &package.test_directories)
        .map(PathBuf::as_path)
        .collect();
    let candidates = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "rs")
            && test_directories
                .iter()
                .any(|tests| path.starts_with(tests) && !in_nested_package(path, tests, manifests))
    })?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let compiled = Compiled::read(packages.iter().flat_map(|package| &package.roots))?;
    let mut findings: Vec<Finding> = compiled
        .unreadable
        .iter()
        .map(|(path, error)| {
            let message = format!("cannot be read as Rust, so its modules are unknown: {error}");
            Finding::error(NAME, relative(root, path), message)
        })
        .collect();
    findings.extend(
        candidates
            .iter()
            .filter(|path| !compiled.files.contains(*path))
            .filter(|path| {
                !test_directories
                    .iter()
                    .any(|tests| compiled.reads_as_data(path, tests))
            })
            .map(|path| {
                Finding::error(
                    NAME,
                    relative(root, path),
                    "is never compiled, no test target and no `mod` line names it; add the `mod` \
                     line or delete the file",
                )
            }),
    );
    Ok(findings)
}

/// A crate below `tests/`, such as a fixture that a test builds, has targets of its own.
fn in_nested_package(path: &Path, tests: &Path, manifests: &[PathBuf]) -> bool {
    manifests
        .iter()
        .filter_map(|manifest| manifest.parent())
        .any(|package| package != tests && package.starts_with(tests) && path.starts_with(package))
}

#[cfg(test)]
#[path = "test_programs/tests.rs"]
mod tests;
