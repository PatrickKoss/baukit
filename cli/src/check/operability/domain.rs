//! OB-L10: the domain crate stays free of `tracing`, so errors are logged once at the boundary.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use toml::{Table, Value};

use super::super::{relative, walk};

const MANIFEST: &str = "Cargo.toml";
const DOMAIN_SUFFIX: &str = "-domain";
/// baukit's framework-free shared types; its other crates are boundary or adapter crates.
const BAUKIT_DOMAIN_CRATES: &[&str] = &["baukit-core"];
const TRACING_CRATE: &str = "tracing";
const DEPENDENCY_TABLES: &[&str] = &["dependencies", "build-dependencies"];

/// A `tracing` dependency in a domain crate's manifest.
pub struct DomainTracing {
    pub path: String,
    pub line: usize,
    pub dependency: String,
}

/// Every `tracing` or `tracing-*` dependency of a crate whose directory ends in `-domain`, or of
/// `baukit-core`. Dev-dependencies are allowed because they never reach the domain's callers.
pub fn domain_tracing(root: &Path) -> Result<Vec<DomainTracing>> {
    let mut found = Vec::new();
    for path in walk::files(root, |path| {
        walk::file_name(path) == MANIFEST && is_domain_crate(path)
    })? {
        let source = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let manifest: Table =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        let display = relative(root, &path);
        found.extend(
            tracing_dependencies(&manifest)
                .into_iter()
                .map(|dependency| DomainTracing {
                    path: display.clone(),
                    line: dependency_line(&source, &dependency),
                    dependency,
                }),
        );
    }
    Ok(found)
}

fn is_domain_crate(manifest: &Path) -> bool {
    manifest
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(DOMAIN_SUFFIX) || BAUKIT_DOMAIN_CRATES.contains(&name))
}

/// Dependency names in `[dependencies]`, `[build-dependencies]` and their `[target.*]` forms.
fn tracing_dependencies(manifest: &Table) -> Vec<String> {
    let targets = manifest
        .get("target")
        .and_then(Value::as_table)
        .into_iter()
        .flat_map(|targets| targets.values().filter_map(Value::as_table));
    let mut names: Vec<String> = std::iter::once(manifest)
        .chain(targets)
        .flat_map(|scope| {
            DEPENDENCY_TABLES
                .iter()
                .filter_map(|table| scope.get(*table).and_then(Value::as_table))
        })
        .flat_map(|dependencies| dependencies.iter())
        .filter(|(name, spec)| is_tracing(&package_name(name, spec)))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The crate a dependency entry pulls in, honouring `package = "..."` renames.
fn package_name(key: &str, spec: &Value) -> String {
    spec.get("package")
        .and_then(Value::as_str)
        .unwrap_or(key)
        .to_owned()
}

fn is_tracing(package: &str) -> bool {
    package == TRACING_CRATE
        || package
            .strip_prefix(TRACING_CRATE)
            .is_some_and(|rest| rest.starts_with('-'))
}

fn dependency_line(source: &str, dependency: &str) -> usize {
    source
        .lines()
        .position(|line| {
            let line = line.trim_start();
            line.strip_prefix(dependency)
                .is_some_and(|rest| rest.starts_with([' ', '=', '.']))
                || line.contains(&format!("dependencies.{dependency}]"))
        })
        .map_or(1, |index| index + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tracing_family_and_renames_only() -> Result<()> {
        let manifest: Table = toml::from_str(
            r#"
[dependencies]
tracing.workspace = true
tracing-subscriber = "0.3"
tracingish = "1"
logging = { package = "tracing", version = "0.1" }
[dev-dependencies]
tracing-test = "0.2"
[target.'cfg(unix)'.build-dependencies]
tracing-core = "0.1"
"#,
        )?;
        assert_eq!(
            tracing_dependencies(&manifest),
            ["logging", "tracing", "tracing-core", "tracing-subscriber"]
        );
        Ok(())
    }

    #[test]
    fn locates_dotted_and_table_forms() {
        let source = "[package]\nname = \"x\"\n[dependencies]\ntracing.workspace = true\n[dependencies.tracing-core]\nversion = \"1\"\n";
        assert_eq!(dependency_line(source, "tracing"), 4);
        assert_eq!(dependency_line(source, "tracing-core"), 5);
    }
}
