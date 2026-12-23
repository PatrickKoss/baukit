//! Runs the build line of the rendered Dockerfile for checkouts that share one target cache.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

use anyhow::{Context as _, Result};

use super::render_dockerfile;

const DAY: Duration = Duration::from_secs(86_400);

/// The `/workspace` of the builder stage. Its `target` stays between builds, as the cache mount does.
struct Builder {
    root: tempfile::TempDir,
    script: String,
}

impl Builder {
    fn new() -> Result<Self> {
        let manifest = toml::from_str(
            r#"
schema_version = 1
template_version = "0.10.8"
[app]
name = "shop"
[capabilities]
backend = true
mobile = false
web = false
[dependencies.baukit]
source = "registry"
version = "0.10.8"
[openapi]
schema = "backend/openapi.json"
"#,
        )?;
        let root = tempfile::tempdir()?;
        let path = root.path().to_str().context("path is not UTF-8")?;
        let dockerfile = render_dockerfile(&manifest)?;
        let start = dockerfile
            .find("    touch target/")
            .context("no build line")?;
        let script = dockerfile[start..]
            .split("/out/\n")
            .next()
            .context("no end of the build line")?;
        let script = format!("{script}/out/\n")
            .replace("/tmp/", &format!("{path}/"))
            .replace("/workspace", &format!("{path}/workspace"))
            .replace("/limits.json", &format!("{path}/limits.json"))
            .replace(" /out", &format!(" {path}/out"));
        fs::create_dir_all(root.path().join("workspace/target"))?;
        fs::write(root.path().join("limits.json"), "{}")?;
        Ok(Self { root, script })
    }

    fn workspace(&self) -> PathBuf {
        self.root.path().join("workspace")
    }

    /// Replaces the sources with a checkout whose files are a day old, as `COPY` keeps their times.
    fn check_out(&self, greeting: &str) -> Result<()> {
        let workspace = self.workspace();
        for entry in fs::read_dir(&workspace)? {
            let entry = entry?;
            if entry.file_name() == "target" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        let main = format!("fn main() {{ println!(\"{{}}\", {greeting}); }}\n");
        for (file, content) in [
            (
                "Cargo.toml",
                "[package]\nname = \"shop-bin\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"shop-bin\"\nversion = \"0.1.0\"\n",
            ),
            ("src/bin/api.rs", main.as_str()),
            ("src/bin/migrate.rs", "fn main() {}\n"),
        ] {
            write_old(&workspace.join(file), content)?;
        }
        Ok(())
    }

    fn build(&self) -> Result<bool> {
        let status = Command::new("sh")
            .args(["-c", &self.script])
            .current_dir(self.workspace())
            .env("CARGO_TARGET_DIR", self.workspace().join("target"))
            .env("BAUKIT_DESTINATION", self.workspace())
            .env_remove("BAUKIT_TRACE_VALIDATION")
            .status()?;
        Ok(status.success())
    }

    fn api_prints(&self) -> Result<String> {
        let output = Command::new(self.root.path().join("out/api")).output()?;
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn compiled_at(&self) -> Result<SystemTime> {
        let api = self.workspace().join("target/release/api");
        Ok(fs::metadata(api)?.modified()?)
    }
}

fn write_old(path: &Path, content: &str) -> Result<()> {
    fs::create_dir_all(path.parent().context("file has a parent")?)?;
    fs::write(path, content)?;
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(SystemTime::now() - DAY)?;
    Ok(())
}

#[test]
fn a_second_checkout_gets_its_own_program() -> Result<()> {
    let builder = Builder::new()?;
    for greeting in ["\"first\"", "\"second\"", "\"first\""] {
        builder.check_out(greeting)?;

        assert!(builder.build()?);

        assert_eq!(builder.api_prints()?, greeting.trim_matches('"'));
    }
    Ok(())
}

#[test]
fn a_failed_build_leaves_no_program_behind() -> Result<()> {
    let builder = Builder::new()?;
    builder.check_out("\"first\"")?;
    assert!(builder.build()?);
    builder.check_out("missing")?;
    assert!(!builder.build()?);
    builder.check_out("\"first\"")?;

    assert!(builder.build()?);

    assert_eq!(builder.api_prints()?, "first");
    Ok(())
}

#[test]
fn the_same_sources_compile_once() -> Result<()> {
    let builder = Builder::new()?;
    builder.check_out("\"first\"")?;
    assert!(builder.build()?);
    let compiled_at = builder.compiled_at()?;
    builder.check_out("\"first\"")?;

    assert!(builder.build()?);

    assert_eq!(builder.compiled_at()?, compiled_at);
    Ok(())
}
