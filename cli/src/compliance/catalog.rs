//! The control catalog in `compliance/controls.toml`.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;

/// Where a repository keeps its control catalog.
pub const CATALOG_PATH: &str = "compliance/controls.toml";

/// Baukit controls and the frameworks they map to.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub catalog: CatalogMetadata,
    pub frameworks: BTreeMap<String, Framework>,
    #[serde(rename = "control")]
    pub controls: Vec<Control>,
    /// Each place baukit uses cryptography, with its post-quantum readiness.
    #[serde(default, rename = "crypto")]
    pub crypto_uses: Vec<CryptoUse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogMetadata {
    pub title: String,
    pub description: String,
    /// Catalog revision, written to the OSCAL `metadata.version`.
    pub revision: String,
    /// RFC 3339 timestamp with a zone, written to the OSCAL `metadata.last-modified`.
    pub last_modified: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Framework {
    pub title: String,
    /// The primary text or official control list the clauses were checked against.
    pub source: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub id: String,
    pub title: String,
    pub statement: String,
    #[serde(default)]
    pub mappings: BTreeMap<String, Vec<String>>,
    pub enforced_by: Vec<Enforcement>,
}

/// One use of cryptography and how a cryptographically relevant quantum computer affects it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoUse {
    pub name: String,
    pub algorithm: String,
    /// The source file that calls the algorithm.
    pub file: String,
    pub quantum: QuantumReadiness,
    /// Why the rating holds, and for `vulnerable` the migration path.
    pub plan: String,
    /// Controls that rely on this use.
    #[serde(default)]
    pub controls: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuantumReadiness {
    /// Symmetric or hash based with at least 256-bit keys or output.
    Resistant,
    /// A classical and a post-quantum algorithm combined.
    Hybrid,
    /// Broken by Shor's algorithm; needs a migration.
    Vulnerable,
}

/// Something in the repository that enforces a control.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Enforcement {
    /// A step of `scripts/ci-gate.sh` or `scripts/quality-gate.sh`.
    Step { step: String },
    /// A named test in a file.
    Test { test: String, name: String },
    /// A policy, template, script or document that must exist.
    File { file: String },
}

impl Enforcement {
    /// One-line form for findings and the OSCAL output.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Step { step } => format!("gate step {step}"),
            Self::Test { test, name } => format!("test {test}::{name}"),
            Self::File { file } => format!("file {file}"),
        }
    }
}

impl Catalog {
    /// Reads the catalog under `root`, or `None` when the repository has none.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but cannot be read or parsed.
    pub fn read(root: &Path) -> Result<Option<Self>> {
        let path = root.join(CATALOG_PATH);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        toml::from_str(&source)
            .map(Some)
            .with_context(|| format!("failed to parse {CATALOG_PATH}"))
    }

    /// Clauses per framework key, each with the controls that map to it, in sorted order.
    #[must_use]
    pub fn clauses(&self) -> BTreeMap<&str, BTreeMap<&str, Vec<&Control>>> {
        let mut clauses: BTreeMap<&str, BTreeMap<&str, Vec<&Control>>> = BTreeMap::new();
        for control in &self.controls {
            for (framework, cited) in &control.mappings {
                for clause in cited {
                    clauses
                        .entry(framework.as_str())
                        .or_default()
                        .entry(clause.as_str())
                        .or_default()
                        .push(control);
                }
            }
        }
        clauses
    }

    /// Problems in the catalog itself, independent of the repository around it.
    ///
    /// # Errors
    ///
    /// Returns an error if a built-in pattern does not compile.
    pub fn problems(&self) -> Result<Vec<String>> {
        let patterns = Patterns::new()?;
        let mut problems = metadata_problems(&self.catalog, &patterns);
        problems.extend(framework_problems(&self.frameworks, &patterns));
        let mut seen = BTreeSet::new();
        for control in &self.controls {
            if !seen.insert(control.id.as_str()) {
                problems.push(format!("{} is defined twice", control.id));
            }
            problems.extend(control_problems(control, &self.frameworks, &patterns));
        }
        problems.extend(crypto_problems(&self.crypto_uses, &seen));
        Ok(problems)
    }
}

struct Patterns {
    control_id: Regex,
    framework_key: Regex,
    timestamp: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            control_id: Regex::new(CONTROL_ID)?,
            framework_key: Regex::new(FRAMEWORK_KEY)?,
            timestamp: Regex::new(TIMESTAMP)?,
        })
    }
}

const CONTROL_ID: &str = r"^[A-Z][A-Z0-9]{1,9}-\d{2,3}$";
const FRAMEWORK_KEY: &str = r"^[a-z][a-z0-9-]*$";
const TIMESTAMP: &str = r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$";

fn metadata_problems(metadata: &CatalogMetadata, patterns: &Patterns) -> Vec<String> {
    let mut problems = Vec::new();
    for (field, value) in [
        ("catalog.title", &metadata.title),
        ("catalog.description", &metadata.description),
        ("catalog.revision", &metadata.revision),
    ] {
        if value.trim().is_empty() {
            problems.push(format!("{field} is empty"));
        }
    }
    if !patterns.timestamp.is_match(&metadata.last_modified) {
        problems.push(format!(
            "catalog.last_modified `{}` is not an RFC 3339 timestamp with a zone",
            metadata.last_modified
        ));
    }
    problems
}

fn framework_problems(
    frameworks: &BTreeMap<String, Framework>,
    patterns: &Patterns,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, framework) in frameworks {
        if !patterns.framework_key.is_match(key) {
            problems.push(format!(
                "framework key `{key}` must be lowercase letters, digits and dashes"
            ));
        }
        if framework.title.trim().is_empty() {
            problems.push(format!("framework `{key}` has no title"));
        }
        if !framework.source.starts_with("https://") {
            problems.push(format!(
                "framework `{key}` needs an https source naming the primary text"
            ));
        }
    }
    problems
}

fn crypto_problems(uses: &[CryptoUse], control_ids: &BTreeSet<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    let mut names = BTreeSet::new();
    for crypto in uses {
        let name = crypto.name.trim();
        if name.is_empty() {
            problems.push("a crypto entry has no name".to_owned());
        } else if !names.insert(name) {
            problems.push(format!("crypto `{name}` is defined twice"));
        }
        if crypto.algorithm.trim().is_empty() || crypto.plan.trim().is_empty() {
            problems.push(format!("crypto `{name}` needs an algorithm and a plan"));
        }
        for control in &crypto.controls {
            if !control_ids.contains(control.as_str()) {
                problems.push(format!("crypto `{name}` names unknown control `{control}`"));
            }
        }
    }
    problems
}

fn control_problems(
    control: &Control,
    frameworks: &BTreeMap<String, Framework>,
    patterns: &Patterns,
) -> Vec<String> {
    let id = &control.id;
    let mut problems = Vec::new();
    if !patterns.control_id.is_match(id) {
        problems.push(format!("control id `{id}` must look like BK-01 or APP-01"));
    }
    if control.title.trim().is_empty() || control.statement.trim().is_empty() {
        problems.push(format!("{id} needs a title and a statement"));
    }
    if control.enforced_by.is_empty() {
        problems.push(format!("{id} names nothing in `enforced_by`"));
    }
    for (framework, clauses) in &control.mappings {
        if !frameworks.contains_key(framework) {
            problems.push(format!("{id} maps to undeclared framework `{framework}`"));
        }
        if clauses.is_empty()
            || clauses
                .iter()
                .any(|clause| clause.trim() != clause || clause.is_empty())
        {
            problems.push(format!(
                "{id} has an empty or padded clause for `{framework}`; leave the framework out instead"
            ));
        }
    }
    problems
}
