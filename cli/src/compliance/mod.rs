//! The compliance control catalog, its OSCAL rendering, the documents generated from it and the
//! product data inventory.

pub mod catalog;
pub mod documents;
pub mod frameworks;
pub mod inventory;
pub mod oscal;
pub mod references;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use crate::{
    architecture::ARCHITECTURE_PATH,
    manifest::{MANIFEST_PATH, read_manifest},
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub use catalog::{CATALOG_PATH, Catalog, Control, Enforcement, Framework};
pub use oscal::OSCAL_PATH;

/// The baukit catalog shipped with the CLI; products add their controls to it.
pub const BAUKIT_CATALOG: &str = include_str!("../../../compliance/controls.toml");
/// Where `baukit compliance render` writes by default, relative to the root.
pub const GENERATED_DIR: &str = "compliance/generated";
const BAUKIT_PREFIX: &str = "BK-";

/// A product's own `compliance/controls.toml`: controls and frameworks added to the baukit catalog.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductControls {
    #[serde(default)]
    pub frameworks: BTreeMap<String, Framework>,
    #[serde(default, rename = "control")]
    pub controls: Vec<Control>,
}

/// What `compliance/controls.toml` holds in a repository.
#[derive(Debug)]
pub enum RepositoryCatalog {
    /// A full catalog with a `[catalog]` table, such as baukit's own.
    Full(Catalog),
    /// Product controls on top of the baukit catalog.
    Product {
        merged: Catalog,
        own: ProductControls,
    },
}

impl RepositoryCatalog {
    /// Controls the repository defines itself.
    #[must_use]
    pub fn own_controls(&self) -> &[Control] {
        match self {
            Self::Full(catalog) => &catalog.controls,
            Self::Product { own, .. } => &own.controls,
        }
    }

    /// Catalog and product problems.
    ///
    /// # Errors
    ///
    /// Returns an error if the embedded catalog or a built-in pattern is broken.
    pub fn problems(&self) -> Result<Vec<String>> {
        match self {
            Self::Full(catalog) => catalog.problems(),
            Self::Product { merged, own } => {
                let mut problems = product_problems(own)?;
                problems.extend(merged.problems()?);
                Ok(problems)
            }
        }
    }

    #[must_use]
    pub fn into_catalog(self) -> Catalog {
        match self {
            Self::Full(catalog)
            | Self::Product {
                merged: catalog, ..
            } => catalog,
        }
    }
}

/// Reads `compliance/controls.toml` under `root`, or `None` when the repository has none.
///
/// # Errors
///
/// Returns an error when the file cannot be read or parsed.
pub fn read_repository_catalog(root: &Path) -> Result<Option<RepositoryCatalog>> {
    let path = root.join(CATALOG_PATH);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let parse_error = || format!("failed to parse {CATALOG_PATH}");
    let value: toml::Table = toml::from_str(&text).with_context(parse_error)?;
    if value.contains_key("catalog") {
        let catalog = toml::from_str(&text).with_context(parse_error)?;
        return Ok(Some(RepositoryCatalog::Full(catalog)));
    }
    let own: ProductControls = toml::from_str(&text).with_context(parse_error)?;
    let merged = merge(baukit_catalog()?, &own);
    Ok(Some(RepositoryCatalog::Product { merged, own }))
}

/// The catalog shipped with this CLI.
///
/// # Errors
///
/// Returns an error if the embedded catalog does not parse.
pub fn baukit_catalog() -> Result<Catalog> {
    toml::from_str(BAUKIT_CATALOG).context("embedded baukit catalog")
}

fn merge(mut base: Catalog, own: &ProductControls) -> Catalog {
    for (key, framework) in &own.frameworks {
        base.frameworks
            .entry(key.clone())
            .or_insert_with(|| framework.clone());
    }
    base.controls.extend(own.controls.iter().cloned());
    base
}

fn product_problems(own: &ProductControls) -> Result<Vec<String>> {
    let baukit = baukit_catalog()?;
    let mut problems = Vec::new();
    for control in &own.controls {
        if control.id.starts_with(BAUKIT_PREFIX) {
            problems.push(format!(
                "{} uses the baukit prefix; product controls use their own, such as APP-01",
                control.id
            ));
        }
    }
    for key in own.frameworks.keys() {
        if baukit.frameworks.contains_key(key) {
            problems.push(format!(
                "framework `{key}` is already in the baukit catalog; map to it without redefining it"
            ));
        }
    }
    Ok(problems)
}

/// Renders `compliance/oscal/component-definition.json` from the catalog under `root`. With
/// `check`, fails when the committed file differs instead of writing it.
///
/// # Errors
///
/// Returns an error when the catalog is missing or invalid, the file cannot be written, or, with
/// `check`, the committed file is stale.
pub fn write_oscal(root: &Path, check: bool) -> Result<String> {
    let Some(catalog) = Catalog::read(root)? else {
        bail!("{CATALOG_PATH} does not exist under {}", root.display());
    };
    let problems = catalog.problems()?;
    if !problems.is_empty() {
        bail!("{CATALOG_PATH} is invalid:\n  {}", problems.join("\n  "));
    }
    let rendered = oscal::render(&catalog)?;
    let path = root.join(OSCAL_PATH);
    if check {
        let committed = references::read_optional(&path)?.unwrap_or_default();
        if committed != rendered {
            bail!("{OSCAL_PATH} is stale; run `baukit compliance oscal`");
        }
        return Ok(format!("checked {OSCAL_PATH}"));
    }
    write_file(&path, &rendered)?;
    Ok(format!("generated {OSCAL_PATH}"))
}

pub(crate) fn render_catalog(root: &Path) -> Result<Catalog> {
    let Some(repository) = read_repository_catalog(root)? else {
        return baukit_catalog();
    };
    let problems = repository.problems()?;
    if !problems.is_empty() {
        bail!("{CATALOG_PATH} is invalid:\n  {}", problems.join("\n  "));
    }
    let catalog = repository.into_catalog();
    let unknown = frameworks::unknown_clauses(&catalog)?;
    if !unknown.is_empty() {
        bail!(
            "{CATALOG_PATH} cites unknown clauses:\n  {}",
            unknown.join("\n  ")
        );
    }
    Ok(catalog)
}

/// Writes the compliance documents for the repository at `root` into `out` (default
/// `compliance/generated`), and the mobile privacy manifest when the product has a mobile app.
///
/// # Errors
///
/// Returns an error when the catalog or the inventory is invalid or a file cannot be written.
pub fn render(root: &Path, out: Option<&Path>) -> Result<Vec<String>> {
    let catalog = render_catalog(root)?;
    let mut inventory = inventory::read(root)?;
    if let Some(inventory) = &mut inventory {
        let problems = inventory.problems();
        if !problems.is_empty() {
            bail!(
                "{} is invalid:\n  {}",
                inventory::INVENTORY_PATH,
                problems.join("\n  ")
            );
        }
        if root.join(MANIFEST_PATH).is_file() {
            inventory.remove_calls_to(&read_manifest(root)?.app.name);
        }
    }
    let directory = out.map_or_else(|| root.join(GENERATED_DIR), Path::to_path_buf);
    let mut files: Vec<(PathBuf, String)> = vec![
        (directory.join("tom.md"), documents::tom(&catalog)),
        (
            directory.join("control-matrix.md"),
            documents::control_matrix(&catalog)?,
        ),
        (
            directory.join("asvs-l2-checklist.md"),
            documents::asvs_checklist(&catalog)?,
        ),
        (
            directory.join("component-definition.json"),
            oscal::render(&catalog)?,
        ),
    ];
    if let Some(inventory) = &inventory {
        files.extend([
            (
                directory.join("record-of-processing.md"),
                inventory::documents::record_of_processing(inventory),
            ),
            (
                directory.join("subprocessors.md"),
                inventory::documents::subprocessors(inventory),
            ),
            (
                directory.join("play-data-safety.md"),
                inventory::stores::play_data_safety(inventory),
            ),
        ]);
    }
    if root.join(ARCHITECTURE_PATH).is_file() {
        files.push((
            directory.join("c5-architecture.md"),
            documents::c5_architecture(ARCHITECTURE_PATH),
        ));
    }
    let mobile = root.join(inventory::MOBILE_APP_CONFIG).is_file();
    if inventory.is_some() || mobile {
        files.push((
            directory.join("PrivacyInfo.xcprivacy"),
            inventory::stores::xcprivacy(inventory.as_ref()),
        ));
    }
    if mobile {
        files.push((
            root.join(inventory::MOBILE_PRIVACY_MANIFEST),
            inventory::stores::expo_privacy_manifest(inventory.as_ref())?,
        ));
    }
    let mut written = Vec::new();
    for (path, text) in files {
        write_file(&path, &text)?;
        written.push(format!(
            "generated {}",
            path.strip_prefix(root).unwrap_or(&path).display()
        ));
    }
    Ok(written)
}

fn write_file(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(path, text).with_context(|| format!("failed to write {}", path.display()))
}
