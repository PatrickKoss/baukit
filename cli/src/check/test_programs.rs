use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::Result;

use self::{modules::Compiled, targets::Package};
use super::{CheckContext, Finding, Rule, relative, walk};

mod build_script;
mod modules;
mod port_sets;
mod targets;

const NAME: &str = "test-programs";
const MAX_TEST_PROGRAMS: usize = 10;
const TESTS: &str = "tests";
const SOURCES: &str = "src";
const NO_TEST: &str = "is never compiled, no test target and no `mod` line names it; add the `mod` \
                       line or delete the file";
const NO_SOURCE: &str = "is dead code, no `mod` line leads to it from a library, a binary or any \
                         other target; add the `mod` line or delete the file";

/// Warns about a crate with more than ten integration test programs, and fails on a file under
/// `tests/` or `src/` that no target compiles.
/// Fails too when one test program implements the generated `ApiPorts` trait more than once.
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
        let listed = walk::files(context.root, |path| {
            path.extension().is_some_and(|extension| extension == "rs")
                || walk::file_name(path) == targets::MANIFEST
        })?;
        let (manifests, rust_files): (Vec<PathBuf>, Vec<PathBuf>) = listed
            .iter()
            .map(|path| walk::normalize(path))
            .partition(|path| walk::file_name(path) == targets::MANIFEST);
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
        findings.extend(never_compiled(&root, &manifests, &rust_files, &packages)?);
        findings.extend(port_sets::findings(
            &root,
            &packages,
            &context.config.test_programs.port_sets,
        )?);
        Ok(findings)
    }
}

fn never_compiled(
    root: &Path,
    manifests: &[PathBuf],
    rust_files: &[PathBuf],
    packages: &[Package],
) -> Result<Vec<Finding>> {
    let test_directories: BTreeSet<&Path> = packages
        .iter()
        .flat_map(|package| &package.test_directories)
        .map(PathBuf::as_path)
        .collect();
    let source_packages: Vec<&Package> = packages
        .iter()
        .filter(|package| {
            !test_directories
                .iter()
                .any(|tests| package.sources.starts_with(tests))
        })
        .collect();
    let owns = |directory: &Path, path: &Path| {
        path.starts_with(directory) && !in_nested_package(path, directory, manifests)
    };
    let is_test = |path: &Path| test_directories.iter().any(|tests| owns(tests, path));
    let is_source = |path: &Path| {
        source_packages
            .iter()
            .any(|package| owns(&package.sources, path))
    };
    let candidates: Vec<&PathBuf> = rust_files
        .iter()
        .filter(|path| is_test(path) || is_source(path))
        .collect();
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
    let mut build_inputs = BTreeSet::new();
    for package in source_packages {
        build_inputs.extend(build_script::named_paths(package)?);
    }
    let is_test_data = |path: &Path| {
        test_directories
            .iter()
            .any(|tests| compiled.reads_as_data(path, tests))
    };
    let is_build_input = |path: &Path| {
        build_inputs
            .iter()
            .any(|input| path == input || (path.starts_with(input) && !compiled.has_file_in(input)))
    };
    let orphans = candidates
        .iter()
        .filter(|path| !compiled.files.contains(**path) && !compiled.reads_as_text(path));
    for path in orphans {
        let message = if is_test(path) {
            if is_test_data(path) {
                continue;
            }
            NO_TEST
        } else {
            if is_build_input(path) {
                continue;
            }
            NO_SOURCE
        };
        findings.push(Finding::error(NAME, relative(root, path), message));
    }
    Ok(findings)
}

/// A crate below `directory`, such as a fixture that a test builds, has targets of its own.
fn in_nested_package(path: &Path, directory: &Path, manifests: &[PathBuf]) -> bool {
    manifests
        .iter()
        .filter_map(|manifest| manifest.parent())
        .any(|package| {
            package != directory && package.starts_with(directory) && path.starts_with(package)
        })
}

#[cfg(test)]
#[path = "test_programs/tests.rs"]
mod tests;
