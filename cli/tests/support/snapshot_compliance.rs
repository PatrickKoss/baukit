use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;

/// Flavors whose `baukit compliance render` output is pinned in full.
pub const COMPLIANCE_FLAVORS: [&str; 1] = ["platform"];

/// A product control that the render merges into the baukit catalog.
pub const PRODUCT_CONTROLS: &str = r#"[[control]]
id = "APP-01"
title = "Product backups"
statement = "The operator restores the product database from a nightly backup."
enforced_by = [{ file = "backend/migrations" }]
mappings = { gdpr = ["Art. 32(1)(c)"], iso27001 = ["8.13"] }
"#;

pub fn compliance_snapshot_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/compliance")
        .join(name)
}

/// Adds the product control to the generated product at `root` and renders into `out`.
pub fn render_compliance(root: &Path, out: &Path) -> Result<()> {
    fs::create_dir_all(root.join("compliance"))?;
    fs::write(root.join("compliance/controls.toml"), PRODUCT_CONTROLS)?;
    baukit_cli::compliance::render(root, Some(out)).map(|_| ())
}
