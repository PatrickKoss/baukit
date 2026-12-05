use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};

/// File name patterns of the release assets the bundle takes: SBOMs, VEX and provenance.
pub const ASSET_PATTERNS: [&str; 7] = [
    "*.cdx.json",
    "*.spdx.json",
    "*.openvex.json",
    "*.vex.json",
    "*.slsa.json",
    "*.provenance.json",
    "*.intoto.jsonl",
];

/// Fetches the attestation assets published with a release.
pub trait ReleaseAssets {
    /// Downloads every asset of `release` that matches [`ASSET_PATTERNS`] into `into`.
    ///
    /// # Errors
    ///
    /// Fails when the release cannot be read.
    fn download(&self, release: &str, into: &Path) -> Result<()>;
}

/// Signs and verifies files as detached Sigstore bundles.
pub trait Signer {
    /// # Errors
    ///
    /// Fails when the signature cannot be made.
    fn sign(&self, file: &Path, bundle: &Path) -> Result<()>;

    /// # Errors
    ///
    /// Fails when `bundle` is not a valid signature of `file` by the trusted key.
    fn verify(&self, file: &Path, bundle: &Path) -> Result<()>;
}

/// Downloads release assets with the GitHub CLI.
#[derive(Debug, Default, Clone)]
pub struct GhReleaseAssets {
    /// `owner/name`; `gh` infers it from the checkout when unset.
    pub repository: Option<String>,
}

impl ReleaseAssets for GhReleaseAssets {
    fn download(&self, release: &str, into: &Path) -> Result<()> {
        let mut command = Command::new("gh");
        command
            .args(["release", "download", release, "--dir"])
            .arg(into);
        if let Some(repository) = &self.repository {
            command.args(["--repo", repository]);
        }
        for pattern in ASSET_PATTERNS {
            command.args(["--pattern", pattern]);
        }
        let output = command
            .output()
            .context("running gh; install the GitHub CLI and log in")?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() || stderr.contains("no assets match") {
            return Ok(());
        }
        bail!("gh release download {release} failed:\n{}", stderr.trim())
    }
}

/// Signs with `cosign sign-blob` and the product cosign key, as `scripts/image-signing.sh` signs
/// images.
#[derive(Debug, Clone)]
pub struct CosignSigner {
    /// A key reference: a path or `env://NAME`.
    pub key: String,
    pub public_key: PathBuf,
    pub signing_config: Option<PathBuf>,
}

impl Signer for CosignSigner {
    fn sign(&self, file: &Path, bundle: &Path) -> Result<()> {
        let mut command = Command::new("cosign");
        command.args(["sign-blob", "--yes", "--key", &self.key]);
        if let Some(config) = &self.signing_config {
            command.arg("--signing-config").arg(config);
        }
        command.arg("--bundle").arg(bundle).arg(file);
        run(&mut command, "cosign sign-blob")
    }

    fn verify(&self, file: &Path, bundle: &Path) -> Result<()> {
        let mut command = Command::new("cosign");
        command
            .args(["verify-blob", "--insecure-ignore-tlog=true", "--key"])
            .arg(&self.public_key)
            .arg("--bundle")
            .arg(bundle)
            .arg(file);
        run(&mut command, "cosign verify-blob")
    }
}

fn run(command: &mut Command, name: &str) -> Result<()> {
    let output = command
        .output()
        .with_context(|| format!("running {name}; install cosign"))?;
    if !output.status.success() {
        bail!(
            "{name} failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}
