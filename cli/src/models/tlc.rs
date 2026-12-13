//! Installs the TLC jar pinned in baukit's `deploy/tools.toml` by sha256, so a baukit bump also
//! bumps TLC in every product.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::check::sha256_hex;

const TOOLS_MANIFEST: &str = include_str!("../../../deploy/tools.toml");
const TOOL: &str = "tla2tools";

/// One tool entry of the `deploy/tools.toml` schema.
#[derive(Clone, Debug, Deserialize)]
pub struct ToolPin {
    pub version: String,
    pub url: String,
    pub sha256: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Manifest {
    tools: BTreeMap<String, toml::Value>,
}

impl ToolPin {
    /// The `tla2tools` pin of the `deploy/tools.toml` this CLI was built with.
    ///
    /// # Errors
    ///
    /// Returns an error when the embedded manifest does not parse or lacks the tool.
    pub fn tla2tools() -> Result<Self> {
        let manifest: Manifest =
            toml::from_str(TOOLS_MANIFEST).context("embedded deploy/tools.toml")?;
        let entry = manifest
            .tools
            .get(TOOL)
            .cloned()
            .ok_or_else(|| anyhow!("deploy/tools.toml has no [tools.{TOOL}]"))?;
        entry
            .try_into()
            .with_context(|| format!("deploy/tools.toml [tools.{TOOL}]"))
    }

    fn download_url(&self) -> String {
        self.url.replace("{version}", &self.version)
    }

    fn digest_for(&self, platform: &str) -> Result<&str> {
        self.sha256
            .get(platform)
            .map(String::as_str)
            .ok_or_else(|| anyhow!("{TOOL} {} has no sha256 for {platform}", self.version))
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
                "--output",
            ])
            .arg(destination)
            .arg(url)
            .status()
            .context("could not run curl to download TLC")?;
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
        other => bail!("no pinned TLC for operating system {other}"),
    };
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => bail!("no pinned TLC for architecture {other}"),
    };
    Ok(format!("{os}-{arch}"))
}

/// Returns `<tools>/bin/tla2tools`, downloading the pinned jar first when the file is missing or
/// its sha256 differs from the pin. A download with the wrong digest is deleted.
///
/// # Errors
///
/// Returns an error when the platform has no digest, the download fails or its digest differs.
pub fn install(pin: &ToolPin, platform: &str, tools: &Path, fetch: &impl Fetch) -> Result<PathBuf> {
    let expected = pin.digest_for(platform)?;
    let bin = tools.join("bin");
    let jar = bin.join(TOOL);
    if digest_of(&jar)?.as_deref() == Some(expected) {
        return Ok(jar);
    }
    fs::create_dir_all(&bin).with_context(|| format!("create {}", bin.display()))?;
    ignore_in_git(tools)?;
    let partial = tempfile::NamedTempFile::new_in(&bin)
        .with_context(|| format!("create a file in {}", bin.display()))?;
    fetch.fetch(&pin.download_url(), partial.path())?;
    let actual = digest_of(partial.path())?.unwrap_or_default();
    if actual != expected {
        bail!(
            "{TOOL} {} download has sha256 {actual}, the pin in deploy/tools.toml is {expected}",
            pin.version
        );
    }
    partial
        .persist(&jar)
        .with_context(|| format!("move TLC to {}", jar.display()))?;
    Ok(jar)
}

/// Products without a root `.gitignore` entry must not commit the jar.
pub(super) fn ignore_in_git(tools: &Path) -> Result<()> {
    let path = tools.join(".gitignore");
    if path.exists() {
        return Ok(());
    }
    fs::write(&path, "*\n").with_context(|| format!("write {}", path.display()))
}

fn digest_of(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(sha256_hex(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const PLATFORM: &str = "linux-amd64";

    struct FakeFetch {
        body: &'static [u8],
        urls: RefCell<Vec<String>>,
    }

    impl FakeFetch {
        fn new(body: &'static [u8]) -> Self {
            Self {
                body,
                urls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Fetch for FakeFetch {
        fn fetch(&self, url: &str, destination: &Path) -> Result<()> {
            self.urls.borrow_mut().push(url.to_owned());
            fs::write(destination, self.body)?;
            Ok(())
        }
    }

    fn pin_for(body: &[u8]) -> ToolPin {
        ToolPin {
            version: "9.9.9".to_owned(),
            url: "https://example.invalid/v{version}/tla2tools.jar".to_owned(),
            sha256: BTreeMap::from([(PLATFORM.to_owned(), sha256_hex(body))]),
        }
    }

    #[test]
    fn the_embedded_pin_names_a_version_and_a_digest_per_platform() -> Result<()> {
        let pin = ToolPin::tla2tools()?;
        assert!(pin.download_url().contains(&pin.version));
        for platform in ["linux-amd64", "linux-arm64", "darwin-arm64"] {
            assert_eq!(pin.digest_for(platform)?.len(), 64, "{platform}");
        }
        Ok(())
    }

    #[test]
    fn installs_a_download_whose_digest_matches_the_pin() -> Result<()> {
        let tools = tempfile::tempdir()?;
        let fetch = FakeFetch::new(b"jar");
        let jar = install(&pin_for(b"jar"), PLATFORM, tools.path(), &fetch)?;
        assert_eq!(jar, tools.path().join("bin/tla2tools"));
        assert_eq!(fs::read(&jar)?, b"jar");
        assert_eq!(fs::read_to_string(tools.path().join(".gitignore"))?, "*\n");
        assert_eq!(
            fetch.urls.borrow().as_slice(),
            ["https://example.invalid/v9.9.9/tla2tools.jar"]
        );
        Ok(())
    }

    #[test]
    fn keeps_an_installed_jar_that_matches_the_pin() -> Result<()> {
        let tools = tempfile::tempdir()?;
        fs::create_dir_all(tools.path().join("bin"))?;
        fs::write(tools.path().join("bin/tla2tools"), b"jar")?;
        let fetch = FakeFetch::new(b"other");
        install(&pin_for(b"jar"), PLATFORM, tools.path(), &fetch)?;
        assert!(fetch.urls.borrow().is_empty());
        Ok(())
    }

    #[test]
    fn replaces_an_installed_jar_from_another_pin() -> Result<()> {
        let tools = tempfile::tempdir()?;
        fs::create_dir_all(tools.path().join("bin"))?;
        fs::write(tools.path().join("bin/tla2tools"), b"old")?;
        let fetch = FakeFetch::new(b"new");
        let jar = install(&pin_for(b"new"), PLATFORM, tools.path(), &fetch)?;
        assert_eq!(fs::read(jar)?, b"new");
        Ok(())
    }

    #[test]
    fn rejects_and_deletes_a_download_with_another_digest() -> Result<()> {
        let tools = tempfile::tempdir()?;
        let fetch = FakeFetch::new(b"tampered");
        let Err(error) = install(&pin_for(b"jar"), PLATFORM, tools.path(), &fetch) else {
            bail!("a tampered download was installed");
        };
        assert!(error.to_string().contains("sha256"), "{error}");
        assert_eq!(fs::read_dir(tools.path().join("bin"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn a_platform_without_a_digest_fails_before_downloading() -> Result<()> {
        let tools = tempfile::tempdir()?;
        let fetch = FakeFetch::new(b"jar");
        assert!(install(&pin_for(b"jar"), "windows-amd64", tools.path(), &fetch).is_err());
        assert!(fetch.urls.borrow().is_empty());
        Ok(())
    }

    #[test]
    fn maps_rust_platform_names_to_manifest_ids() -> Result<()> {
        assert_eq!(platform_id("linux", "x86_64")?, "linux-amd64");
        assert_eq!(platform_id("linux", "aarch64")?, "linux-arm64");
        assert_eq!(platform_id("macos", "aarch64")?, "darwin-arm64");
        assert!(platform_id("windows", "x86_64").is_err());
        assert!(platform_id("linux", "riscv64").is_err());
        Ok(())
    }
}
