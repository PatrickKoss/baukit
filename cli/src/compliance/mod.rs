//! The compliance control catalog and its OSCAL rendering.

pub mod catalog;
pub mod oscal;
pub mod references;

use std::{fs, path::Path};

use anyhow::{Context, Result, bail};

pub use catalog::{CATALOG_PATH, Catalog, Control, Enforcement, Framework};
pub use oscal::OSCAL_PATH;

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
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(&path, rendered).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(format!("generated {OSCAL_PATH}"))
}
