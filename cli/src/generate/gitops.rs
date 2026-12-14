use std::{fs, path::Path};

use anyhow::{Context, Result, bail};
use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::manifest::{ReleasedBy, read_manifest};

use super::{render::RenderedFiles, template_files::render_matching};

/// The overlays, the release and promote workflows, and the scripts only they call. A product with
/// `[gitops] released_by = "external"` has none of them.
const RELEASE_FILES: &[&str] = &[
    "deploy/gitops/**",
    "deploy/cosign-signing-config.json",
    ".github/workflows/release.yml",
    ".github/workflows/promote.yml",
    "scripts/release.sh",
    "scripts/promote.sh",
    "scripts/check-release.sh",
    "scripts/baukit-commit.py",
    "scripts/image-signing.sh",
    "scripts/gitops-git.sh",
    "scripts/gitops-pins.py",
    "scripts/generate-vex.py",
    "scripts/generate-provenance.py",
    "scripts/gitops-pins.test.py",
    "scripts/release-dry-run.test.py",
];

/// The release builds images with it, and so do the strict gate and developers.
const DOCKER_SCRIPT: &str = "scripts/docker.sh";

/// Product-owned starting points an existing product may lack after an upgrade.
const SCAFFOLD_FILES: &[&str] = &["models/README.md", "compliance/controls.toml"];

fn glob_set(patterns: &[&str]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern)?);
    }
    Ok(builder.build()?)
}

pub(crate) fn remove_release_files(rendered: &mut RenderedFiles) -> Result<()> {
    let release_files = glob_set(RELEASE_FILES)?;
    rendered.retain(|path, _| !release_files.is_match(path));
    Ok(())
}

/// Writes the GitOps files missing from the product at `root` and returns one line per file:
/// `added <path>` or `kept <path>` for an existing file that differs from the template.
///
/// # Errors
///
/// Fails when `baukit.toml` is missing or invalid, the product has no backend, another repository
/// releases it, or a file cannot be read or written.
pub fn generate_gitops(root: &Path) -> Result<Vec<String>> {
    let manifest = read_manifest(root)?;
    if !manifest.capabilities.components.backend() {
        bail!("GitOps overlays deploy backend images; baukit.toml has backend = false");
    }
    if manifest.gitops.unwrap_or_default().released_by == ReleasedBy::External {
        bail!(
            "another repository releases this product; baukit.toml has [gitops] released_by = \"external\". Remove the key to release it from this repository"
        );
    }
    let mut lines = add_missing(root, &[RELEASE_FILES, &[DOCKER_SCRIPT]].concat())?;
    lines.push(
        "next: run `baukit check template-files --update` and follow deploy/gitops/README.md"
            .to_owned(),
    );
    Ok(lines)
}

/// Writes the models and compliance scaffolds missing from the product at `root` and returns one
/// line per file, like [`generate_gitops`].
///
/// # Errors
///
/// Fails when `baukit.toml` is missing or invalid, or a file cannot be read or written.
pub fn generate_scaffolds(root: &Path) -> Result<Vec<String>> {
    add_missing(root, SCAFFOLD_FILES)
}

fn add_missing(root: &Path, patterns: &[&str]) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for (relative, contents) in render_matching(root, &glob_set(patterns)?)? {
        let path = root.join(&relative);
        if path.exists() {
            let existing =
                fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            if existing != contents {
                lines.push(format!("kept {relative} (differs from the template)"));
            }
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents)
            .with_context(|| format!("could not write {}", path.display()))?;
        lines.push(format!("added {relative}"));
    }
    Ok(lines)
}
