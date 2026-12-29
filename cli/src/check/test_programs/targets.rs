//! The targets of a Cargo package: what its manifest declares and what Cargo finds by itself.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use toml::{Table, Value};

use super::{SOURCES, TESTS};
use crate::check::walk::{self, normalize};

pub(super) const MANIFEST: &str = "Cargo.toml";

/// One kind of target with the key that turns its discovery off.
struct Kind {
    section: &'static str,
    discovery: &'static str,
    directory: &'static str,
}

const TEST: Kind = Kind {
    section: "test",
    discovery: "autotests",
    directory: TESTS,
};
const OTHER_KINDS: [Kind; 3] = [
    Kind {
        section: "bin",
        discovery: "autobins",
        directory: "src/bin",
    },
    Kind {
        section: "example",
        discovery: "autoexamples",
        directory: "examples",
    },
    Kind {
        section: "bench",
        discovery: "autobenches",
        directory: "benches",
    },
];
const BUILD_SCRIPT: &str = "build.rs";
const FIXED_ROOTS: [&str; 2] = ["src/lib.rs", "src/main.rs"];

pub(super) struct Package {
    pub(super) manifest: PathBuf,
    pub(super) test_programs: usize,
    /// The first file of every integration test program.
    pub(super) test_roots: BTreeSet<PathBuf>,
    /// The first file of every target.
    pub(super) roots: BTreeSet<PathBuf>,
    /// The package's own `tests/`, and the `tests/` elsewhere that a `[[test]]` path points into.
    pub(super) test_directories: BTreeSet<PathBuf>,
    pub(super) sources: PathBuf,
    pub(super) build_scripts: Vec<PathBuf>,
}

impl Package {
    /// `None` for a file that is no TOML, such as a template, and for a workspace without a package.
    pub(super) fn read(manifest: &Path) -> Result<Option<Self>> {
        let Some(text) = walk::read_text(manifest)? else {
            return Ok(None);
        };
        let (Ok(table), Some(directory)) = (text.parse::<Table>(), manifest.parent()) else {
            return Ok(None);
        };
        let Some(package) = table.get("package") else {
            return Ok(None);
        };
        let declared = declared(&table, directory, &TEST);
        let declared_files: BTreeSet<PathBuf> = declared
            .iter()
            .flat_map(|target| target.files.clone())
            .collect();
        let discovered = discovered(package, directory, &TEST)?;
        let mut names: BTreeSet<&str> =
            declared.iter().map(|target| target.name.as_str()).collect();
        names.extend(
            discovered
                .iter()
                .filter(|(_, file)| !declared_files.contains(file))
                .map(|(name, _)| name.as_str()),
        );
        let mut test_directories = BTreeSet::from([directory.join(TESTS)]);
        test_directories.extend(
            declared_files
                .iter()
                .filter_map(|file| tests_directory(file)),
        );
        let test_programs = names.len();
        let mut test_roots = declared_files;
        test_roots.extend(discovered.into_iter().map(|(_, file)| file));
        let mut roots = test_roots.clone();
        roots.extend(other_roots(&table, package, directory)?);
        let build_scripts: Vec<PathBuf> = package
            .get("build")
            .and_then(Value::as_str)
            .into_iter()
            .chain([BUILD_SCRIPT])
            .map(|path| normalize(&directory.join(path)))
            .collect();
        roots.extend(build_scripts.iter().cloned());
        Ok(Some(Self {
            manifest: manifest.to_owned(),
            test_programs,
            test_roots,
            roots,
            test_directories,
            sources: directory.join(SOURCES),
            build_scripts,
        }))
    }
}

struct Target {
    name: String,
    /// Where the target may start. Without a `path` Cargo knows two places.
    files: Vec<PathBuf>,
}

fn declared(table: &Table, directory: &Path, kind: &Kind) -> Vec<Target> {
    table
        .get(kind.section)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|target| {
            let name = target.get("name")?.as_str()?;
            let files = match target.get("path").and_then(Value::as_str) {
                Some(path) => vec![normalize(&directory.join(path))],
                None => {
                    let parent = directory.join(kind.directory);
                    vec![
                        parent.join(format!("{name}.rs")),
                        parent.join(name).join("main.rs"),
                    ]
                }
            };
            Some(Target {
                name: name.to_owned(),
                files,
            })
        })
        .collect()
}

/// `<directory>/<name>.rs` and `<directory>/<name>/main.rs`, unless the package turns it off.
fn discovered(package: &Value, directory: &Path, kind: &Kind) -> Result<Vec<(String, PathBuf)>> {
    let parent = directory.join(kind.directory);
    if package.get(kind.discovery).and_then(Value::as_bool) == Some(false) || !parent.is_dir() {
        return Ok(Vec::new());
    }
    let mut targets = Vec::new();
    for entry in
        fs::read_dir(&parent).with_context(|| format!("failed to read {}", parent.display()))?
    {
        let path = entry?.path();
        let file = if path.is_dir() {
            path.join("main.rs")
        } else {
            path.clone()
        };
        let is_rust = file.extension().is_some_and(|extension| extension == "rs");
        if let Some(name) = path.file_stem().and_then(|stem| stem.to_str())
            && is_rust
            && file.is_file()
        {
            targets.push((name.to_owned(), file));
        }
    }
    Ok(targets)
}

fn other_roots(table: &Table, package: &Value, directory: &Path) -> Result<Vec<PathBuf>> {
    let mut roots: Vec<PathBuf> = table
        .get("lib")
        .and_then(|lib| lib.get("path"))
        .and_then(Value::as_str)
        .into_iter()
        .chain(FIXED_ROOTS)
        .map(|path| normalize(&directory.join(path)))
        .collect();
    for kind in &OTHER_KINDS {
        let declared = declared(table, directory, kind);
        roots.extend(declared.into_iter().flat_map(|target| target.files));
        roots.extend(
            discovered(package, directory, kind)?
                .into_iter()
                .map(|(_, file)| file),
        );
    }
    Ok(roots)
}

fn tests_directory(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|directory| walk::file_name(directory) == TESTS)
        .map(Path::to_owned)
}
