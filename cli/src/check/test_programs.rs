use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "test-programs";
const MAX_TEST_PROGRAMS: usize = 10;

/// Warns about a crate with more than ten integration test programs. Cargo links every
/// `[[test]]` target and every file directly under `tests/` into its own executable, and each one
/// holds a copy of the crate's dependencies. One `tests/main.rs` with a `mod` per file links once.
pub struct TestPrograms;

impl Rule for TestPrograms {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let manifests = walk::files(context.root, |path| {
            path.file_name().is_some_and(|name| name == "Cargo.toml")
        })?;
        let mut findings = Vec::new();
        for manifest in manifests {
            let Some(text) = walk::read_text(&manifest)? else {
                continue;
            };
            let (Ok(table), Some(crate_dir)) = (text.parse::<toml::Table>(), manifest.parent())
            else {
                continue;
            };
            let programs = test_programs(&table, crate_dir)?;
            if programs > MAX_TEST_PROGRAMS {
                findings.push(Finding::note(
                    NAME,
                    relative(context.root, &manifest),
                    format!(
                        "links {programs} integration test programs, more than {MAX_TEST_PROGRAMS}; \
                         declare the files as modules of one `tests/main.rs`"
                    ),
                ));
            }
        }
        Ok(findings)
    }
}

fn test_programs(table: &toml::Table, crate_dir: &Path) -> Result<usize> {
    let Some(package) = table.get("package") else {
        return Ok(0);
    };
    let mut names: BTreeSet<String> = table
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|target| target.get("name")?.as_str())
        .map(str::to_owned)
        .collect();
    let discovers = package.get("autotests").and_then(toml::Value::as_bool) != Some(false);
    if discovers {
        let declared = declared_files(table, crate_dir);
        names.extend(
            discovered_targets(&crate_dir.join("tests"))?
                .into_iter()
                .filter(|(_, file)| !declared.contains(file))
                .map(|(name, _)| name),
        );
    }
    Ok(names.len())
}

fn declared_files(table: &toml::Table, crate_dir: &Path) -> BTreeSet<PathBuf> {
    table
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|target| target.get("path")?.as_str())
        .map(|path| crate_dir.join(path))
        .collect()
}

/// `tests/<name>.rs` and `tests/<name>/main.rs`, the files Cargo links without a declaration.
fn discovered_targets(tests: &Path) -> Result<Vec<(String, PathBuf)>> {
    if !tests.is_dir() {
        return Ok(Vec::new());
    }
    let mut targets = Vec::new();
    for entry in
        fs::read_dir(tests).with_context(|| format!("failed to read {}", tests.display()))?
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{CheckConfig, CheckOptions, Severity};

    const PACKAGE: &str = "[package]\nname = \"app\"\n";

    fn findings(root: &Path) -> Result<Vec<Finding>> {
        let config = CheckConfig::default();
        TestPrograms.run(&CheckContext {
            root,
            config: &config,
            options: CheckOptions::default(),
        })
    }

    fn product(manifest: &str, files: &[String]) -> Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        let crate_dir = root.path().join("backend/crates/app");
        for file in files {
            let path = crate_dir.join("tests").join(file);
            fs::create_dir_all(path.parent().context("a test file has a directory")?)?;
            fs::write(path, "")?;
        }
        fs::create_dir_all(&crate_dir)?;
        fs::write(crate_dir.join("Cargo.toml"), manifest)?;
        Ok(root)
    }

    fn numbered(count: usize) -> Vec<String> {
        (0..count).map(|index| format!("t{index}.rs")).collect()
    }

    fn declared(count: usize) -> String {
        let targets: String = (0..count)
            .map(|index| {
                format!("[[test]]\nname = \"d{index}\"\npath = \"../../tests/d{index}.rs\"\n")
            })
            .collect();
        format!("{PACKAGE}{targets}")
    }

    #[test]
    fn ten_programs_pass_and_eleven_are_a_note() -> Result<()> {
        assert!(findings(product(&declared(10), &[])?.path())?.is_empty());
        let root = product(&declared(11), &[])?;
        let found = findings(root.path())?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Note);
        assert_eq!(
            found[0].to_string(),
            "test-programs: backend/crates/app/Cargo.toml: note: links 11 integration test \
             programs, more than 10; declare the files as modules of one `tests/main.rs`"
        );
        Ok(())
    }

    #[test]
    fn files_cargo_discovers_count_and_their_modules_do_not() -> Result<()> {
        let mut files = numbered(9);
        files.push("flows/main.rs".to_owned());
        files.push("support/mod.rs".to_owned());
        assert!(findings(product(PACKAGE, &files)?.path())?.is_empty());
        files.push("last.rs".to_owned());
        assert_eq!(findings(product(PACKAGE, &files)?.path())?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_declared_file_counts_once_and_autotests_false_stops_discovery() -> Result<()> {
        let renamed = format!("{PACKAGE}[[test]]\nname = \"renamed\"\npath = \"tests/t0.rs\"\n");
        assert!(findings(product(&renamed, &numbered(10))?.path())?.is_empty());
        let manual = format!("{PACKAGE}autotests = false\n");
        assert!(findings(product(&manual, &numbered(11))?.path())?.is_empty());
        Ok(())
    }
}
