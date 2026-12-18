#![cfg(all(test, unix))]
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, doctor, generate_new};

const FAKE_COREPACK: &str = r#"#!/bin/sh
browsers=${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}
case "$*" in
  *"install --frozen-lockfile"*) mkdir -p "$TEST_PLAYWRIGHT_MODULE" ;;
  *"exec playwright install --dry-run chromium chromium-headless-shell webkit")
    for browser in chromium-1 chromium_headless_shell-1 webkit-1; do
      printf '  Install location:    %s\n' "$browsers/$browser"
    done
    ;;
  *"exec playwright install"*" chromium chromium-headless-shell webkit")
    for browser in chromium-1 chromium_headless_shell-1 webkit-1; do
      mkdir -p "$browsers/$browser"
      : >"$browsers/$browser/INSTALLATION_COMPLETE"
    done
    (cd "$browsers" && pwd -P) >>"$TEST_INSTALL_LOG"
    ;;
  *) exit 2 ;;
esac
"#;
const READERS: [&str; 3] = [
    "sh scripts/preflight.sh",
    "make --silent preflight",
    "sh scripts/quality-gate.sh --step web-install",
];

struct Product {
    _parent: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
}

impl Product {
    fn generate(name: &str) -> Result<Self> {
        let parent = tempfile::tempdir()?;
        let base = parent.path().canonicalize()?;
        let root = generate_new(&NewOptions {
            name: name.to_owned(),
            directory: base.clone(),
            components: Components::from([Component::Backend, Component::Web]),
            auth: None,
            force: false,
            into_existing: false,
            resolve_lockfiles: false,
            baukit_path: None,
            port_offset: 0,
            quality: QualityProfile::Strict,
            issued_on: None,
        })?;
        let bin = base.join("bin");
        fs::create_dir(&bin)?;
        let corepack = bin.join("corepack");
        fs::write(&corepack, FAKE_COREPACK)?;
        fs::set_permissions(&corepack, fs::Permissions::from_mode(0o700))?;
        Ok(Self {
            _parent: parent,
            home: base,
            root,
        })
    }

    fn run(&self, command: &str, directory: &Path, browsers: Option<&str>) -> Result<String> {
        let mut shell = Command::new("sh");
        shell
            .args(["-ec", command])
            .current_dir(directory)
            .env(
                "PATH",
                format!("{}:{}", self.home.join("bin").display(), env::var("PATH")?),
            )
            .env("HOME", &self.home)
            .env_remove("XDG_CACHE_HOME")
            .env_remove("PLAYWRIGHT_BROWSERS_PATH")
            .env_remove("BAUKIT_GATE_COUNTS")
            .env_remove("BAUKIT_GATE_LOG_DIR")
            .env("BAUKIT_PREBUILT_IMAGES", "true")
            .env("TEST_INSTALL_LOG", self.install_log())
            .env(
                "TEST_PLAYWRIGHT_MODULE",
                self.root.join("web/node_modules/@playwright/test"),
            );
        if let Some(browsers) = browsers {
            shell.env("PLAYWRIGHT_BROWSERS_PATH", browsers);
        }
        let output = shell.output()?;
        ensure!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    fn install_log(&self) -> PathBuf {
        self.home.join("installs")
    }

    fn installs(&self) -> Result<String> {
        Ok(fs::read_to_string(self.install_log())?)
    }

    fn ci_browser_install(&self) -> Result<(String, Option<String>)> {
        let workflow: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(
            self.root.join(".github/workflows/ci.yml"),
        )?)?;
        let job = &workflow["jobs"]["strict-quality"];
        let step = job["steps"]
            .as_sequence()
            .context("strict-quality has no steps")?
            .iter()
            .find(|step| step["name"] == "Install Playwright browsers")
            .context("strict-quality installs no browsers")?;
        let browsers = [step, job]
            .iter()
            .find_map(|scope| scope["env"]["PLAYWRIGHT_BROWSERS_PATH"].as_str())
            .map(|path| path.replace("${{ github.workspace }}", &self.root.display().to_string()));
        let run = step["run"].as_str().context("the step runs nothing")?;
        Ok((run.to_owned(), browsers))
    }

    fn append_manifest(&self, extra: &str) -> Result<()> {
        let path = self.root.join("baukit.toml");
        let manifest = fs::read_to_string(&path)?;
        fs::write(&path, format!("{manifest}\n{extra}"))?;
        Ok(())
    }
}

#[test]
fn every_reader_finds_the_browsers_that_ci_installs() -> Result<()> {
    let product = Product::generate("browser-app")?;
    let (install, browsers) = product.ci_browser_install()?;
    product.run(&install, &product.root.join("web"), browsers.as_deref())?;
    for reader in READERS {
        product.run(reader, &product.root, None)?;
    }
    let shared = product.home.join(".cache/ms-playwright");
    assert_eq!(product.installs()?, format!("{}\n", shared.display()));
    Ok(())
}

#[test]
fn every_reader_takes_the_browser_directory_of_the_environment() -> Result<()> {
    for (value, directory) in [
        ("web/.playwright-browsers", "web/.playwright-browsers"),
        ("$ROOT/shared-browsers", "shared-browsers"),
    ] {
        for reader in READERS {
            let product = Product::generate("override-app")?;
            let value = value.replace("$ROOT", &product.root.display().to_string());
            product.run(reader, &product.root, Some(&value))?;
            let expected = product.root.join(directory);
            assert_eq!(
                product.installs()?,
                format!("{}\n", expected.display()),
                "{reader} with {value}"
            );
        }
    }
    Ok(())
}

#[test]
fn preflight_hands_its_command_the_directory_it_checked() -> Result<()> {
    let product = Product::generate("command-app")?;
    let seen = product.run(
        "sh scripts/preflight.sh -- printenv PLAYWRIGHT_BROWSERS_PATH",
        &product.root,
        None,
    )?;
    let shared = product.home.join(".cache/ms-playwright");
    assert!(
        seen.ends_with(&format!("\n{}\n", shared.display())),
        "{seen}"
    );
    Ok(())
}

#[test]
fn a_missing_headless_shell_is_installed() -> Result<()> {
    let product = Product::generate("shell-app")?;
    let browsers = product.home.join(".cache/ms-playwright");
    for browser in ["chromium-1", "webkit-1"] {
        fs::create_dir_all(browsers.join(browser))?;
        fs::write(browsers.join(browser).join("INSTALLATION_COMPLETE"), "")?;
    }
    product.run("sh scripts/preflight.sh", &product.root, None)?;
    assert_eq!(product.installs()?, format!("{}\n", browsers.display()));
    Ok(())
}

#[test]
fn only_the_web_lane_of_the_gate_installs_browsers() -> Result<()> {
    let product = Product::generate("lane-app")?;
    product.run(
        "sh scripts/quality-gate.sh --step preflight",
        &product.root,
        None,
    )?;
    product.run(
        "BAUKIT_PLAYWRIGHT_IMAGE=1 sh scripts/quality-gate.sh --step web-install",
        &product.root,
        None,
    )?;
    assert!(!product.install_log().exists());
    product.run(
        "sh scripts/quality-gate.sh --step web-install",
        &product.root,
        None,
    )?;
    let shared = product.home.join(".cache/ms-playwright");
    assert_eq!(product.installs()?, format!("{}\n", shared.display()));
    Ok(())
}

#[test]
fn a_relative_ci_browser_directory_is_rejected() -> Result<()> {
    for (value, accepted) in [
        ("web/.playwright-browsers", false),
        ("0", false),
        ("~/browsers", false),
        ("/opt/browsers", true),
        ("${{ github.workspace }}/web/.playwright-browsers", true),
    ] {
        let product = Product::generate("relative-app")?;
        product.append_manifest(&format!(
            "[quality.ci.env]\nPLAYWRIGHT_BROWSERS_PATH = \"{value}\"\n"
        ))?;
        let message = doctor(&product.root)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert_eq!(
            !message.contains("quality.ci.env.PLAYWRIGHT_BROWSERS_PATH"),
            accepted,
            "{value}: {message}"
        );
    }
    Ok(())
}
