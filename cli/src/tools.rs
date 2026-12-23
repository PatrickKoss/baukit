//! Installs the tools that the CLI runs itself. Baukit's `deploy/tools.toml` pins each one by
//! sha256, so a baukit bump also bumps it in every product.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::check::sha256_hex;

const MANIFEST: &str = include_str!("../../deploy/tools.toml");
/// TLC, one jar for every platform.
pub const TLA2TOOLS: &str = "tla2tools";
/// Draws Mermaid text as a picture.
pub const MERMAN_CLI: &str = "merman-cli";
/// The font of the pictures.
pub const INTER: &str = "inter";

/// One tool entry of the `deploy/tools.toml` schema.
#[derive(Clone, Debug, Deserialize)]
pub struct ToolPin {
    #[serde(skip)]
    pub name: String,
    pub version: String,
    /// The download, with `{version}` and `{platform}` for the parts that change.
    pub url: String,
    /// The files to take out of an archive, with the same two placeholders. Empty when the download
    /// is the tool itself.
    #[serde(default)]
    pub members: Vec<String>,
    /// What upstream calls a platform, where it has a name of its own.
    #[serde(default)]
    pub platform_names: BTreeMap<String, String>,
    pub sha256: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Manifest {
    tools: BTreeMap<String, toml::Value>,
    /// Tools that only the CLI installs.
    #[serde(default, rename = "cli-tools")]
    cli_tools: BTreeMap<String, toml::Value>,
}

impl ToolPin {
    /// The pin of `name` in the `deploy/tools.toml` this CLI was built with.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedded manifest does not parse or lacks the tool.
    pub fn embedded(name: &str) -> Result<Self> {
        let manifest: Manifest = toml::from_str(MANIFEST).context("embedded deploy/tools.toml")?;
        let entry = manifest
            .cli_tools
            .get(name)
            .or_else(|| manifest.tools.get(name))
            .cloned()
            .ok_or_else(|| anyhow!("deploy/tools.toml has no tool {name}"))?;
        let mut pin: Self = entry
            .try_into()
            .with_context(|| format!("deploy/tools.toml, tool {name}"))?;
        name.clone_into(&mut pin.name);
        Ok(pin)
    }

    fn fill(&self, template: &str, platform: &str) -> String {
        let upstream = self
            .platform_names
            .get(platform)
            .map_or(platform, String::as_str);
        template
            .replace("{version}", &self.version)
            .replace("{platform}", upstream)
    }

    fn digest_for(&self, platform: &str) -> Result<&str> {
        self.sha256
            .get(platform)
            .map(String::as_str)
            .ok_or_else(|| {
                anyhow!(
                    "{} {} has no sha256 for {platform}",
                    self.name,
                    self.version
                )
            })
    }
}

/// Downloads a URL to a file.
pub trait Fetch {
    /// # Errors
    ///
    /// Fails when the download does not complete.
    fn fetch(&self, url: &str, destination: &Path) -> Result<()>;
}

/// Downloads with `curl`, as `scripts/install-deploy-tools.sh` does.
#[derive(Debug, Default, Clone, Copy)]
pub struct CurlFetch;

impl Fetch for CurlFetch {
    fn fetch(&self, url: &str, destination: &Path) -> Result<()> {
        let status = Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--retry",
                "3",
                "--retry-all-errors",
                "--output",
            ])
            .arg(destination)
            .arg(url)
            .status()
            .with_context(|| format!("could not run curl to download {url}"))?;
        if !status.success() {
            bail!("curl could not download {url}");
        }
        Ok(())
    }
}

/// The `deploy/tools.toml` platform id of this host, such as `linux-amd64`.
///
/// # Errors
///
/// Returns an error on an OS or architecture the manifest has no name for.
pub fn host_platform() -> Result<String> {
    platform_id(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_id(os: &str, arch: &str) -> Result<String> {
    let os = match os {
        "linux" => "linux",
        "macos" => "darwin",
        other => bail!("no pinned tools for operating system {other}"),
    };
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => bail!("no pinned tools for architecture {other}"),
    };
    Ok(format!("{os}-{arch}"))
}

/// Installs a tool below `tools` and returns its path. A download with a sha256 other than the pin
/// is deleted.
///
/// A tool that is one file becomes `<tools>/bin/<name>`, and an installed file with another sha256 is
/// replaced. The members of an archive go side by side into a directory named after the sha256 of the
/// archive. It appears once all of them are there, and an existing one is taken as it is.
///
/// # Errors
///
/// Returns an error when the platform has no digest, the download fails, its digest differs or the
/// archive lacks a member.
pub fn install(pin: &ToolPin, platform: &str, tools: &Path, fetch: &impl Fetch) -> Result<PathBuf> {
    let expected = pin.digest_for(platform)?;
    let bin = tools.join("bin");
    let installed = if pin.members.is_empty() {
        bin.join(&pin.name)
    } else {
        tools.join("unpacked").join(&pin.name).join(expected)
    };
    let is_current = if pin.members.is_empty() {
        digest_of(&installed)?.as_deref() == Some(expected)
    } else {
        installed.is_dir()
    };
    if is_current {
        return Ok(installed);
    }
    fs::create_dir_all(&bin).with_context(|| format!("create {}", bin.display()))?;
    ignore_in_git(tools)?;
    let partial = tempfile::NamedTempFile::new_in(&bin)
        .with_context(|| format!("create a file in {}", bin.display()))?;
    let url = pin.fill(&pin.url, platform);
    fetch.fetch(&url, partial.path())?;
    let actual = digest_of(partial.path())?.unwrap_or_default();
    if actual != expected {
        bail!(
            "{} {} download has sha256 {actual}, the pin in deploy/tools.toml is {expected}",
            pin.name,
            pin.version
        );
    }
    if pin.members.is_empty() {
        partial
            .persist(&installed)
            .with_context(|| format!("move {} to {}", pin.name, installed.display()))?;
    } else {
        let members: Vec<String> = pin
            .members
            .iter()
            .map(|member| pin.fill(member, platform))
            .collect();
        unpack(partial.path(), is_zip(&url), &members, &installed)
            .with_context(|| format!("install {} {}", pin.name, pin.version))?;
    }
    Ok(installed)
}

fn is_zip(url: &str) -> bool {
    Path::new(url).extension() == Some(OsStr::new("zip"))
}

/// Puts `members` of `archive` into the new directory `target`, without the folders around them.
fn unpack(archive: &Path, is_zip: bool, members: &[String], target: &Path) -> Result<()> {
    let parent = target.parent().context("a tool needs a directory")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let scratch = tempfile::tempdir_in(parent)
        .with_context(|| format!("create a directory in {}", parent.display()))?;
    let extracted = scratch.path().join("extracted");
    let flat = scratch.path().join("flat");
    for directory in [&extracted, &flat] {
        fs::create_dir(directory).with_context(|| format!("create {}", directory.display()))?;
    }
    extract(archive, is_zip, members, &extracted)?;
    for member in members {
        let name = Path::new(member)
            .file_name()
            .with_context(|| format!("`{member}` names no file"))?;
        fs::rename(extracted.join(member), flat.join(name))
            .with_context(|| format!("the archive has no file `{member}`"))?;
    }
    match fs::rename(&flat, target) {
        Err(_) if target.is_dir() => Ok(()),
        moved => moved.with_context(|| format!("move the files to {}", target.display())),
    }
}

fn extract(archive: &Path, is_zip: bool, members: &[String], into: &Path) -> Result<()> {
    let (mut command, needs) = if is_zip {
        let mut unzip = Command::new("unzip");
        unzip.arg("-q").arg(archive).args(members);
        unzip.arg("-d").arg(into);
        (unzip, "unzip")
    } else {
        let mut tar = Command::new("tar");
        tar.arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(into)
            .args(members);
        (tar, "tar, and xz for a .tar.xz file")
    };
    let output = command
        .output()
        .with_context(|| format!("cannot unpack the archive; install {needs}"))?;
    if !output.status.success() {
        bail!(
            "cannot unpack the archive with {needs}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Products without a root `.gitignore` entry must not commit the tools.
pub(crate) fn ignore_in_git(tools: &Path) -> Result<()> {
    let path = tools.join(".gitignore");
    if path.exists() {
        return Ok(());
    }
    fs::write(&path, "*\n").with_context(|| format!("write {}", path.display()))
}

fn digest_of(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(sha256_hex(&bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

#[cfg(test)]
mod tests;
