use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, anyhow, bail};

use super::ports::History;
use crate::security_txt::CivilDate;

const DEFAULT_BASES: [&str; 3] = ["origin/HEAD", "origin/main", "origin/master"];

/// [`History`] of the checkout that holds `directory`, as of its last fetch.
pub(super) struct Git {
    directory: PathBuf,
    base: String,
}

impl Git {
    pub(super) fn open(directory: &Path, base: Option<&str>) -> Result<Self> {
        let candidates = base.map_or_else(|| DEFAULT_BASES.to_vec(), |base| vec![base]);
        for candidate in &candidates {
            let git = Self {
                directory: directory.to_path_buf(),
                base: (*candidate).to_owned(),
            };
            let commit = format!("{candidate}^{{commit}}");
            let found = git.run(&["rev-parse", "--verify", "--quiet", &commit], None)?;
            if found.status.success() {
                return Ok(git);
            }
        }
        bail!(
            "{} has no git revision {}; pass the branch that is deployed with --base",
            directory.display(),
            candidates.join(", ")
        )
    }

    fn run(&self, arguments: &[&str], path: Option<OsString>) -> Result<Output> {
        Command::new("git")
            .arg("-C")
            .arg(&self.directory)
            .args(arguments)
            .args(path)
            .env("TZ", "UTC")
            .output()
            .context("running git")
    }

    fn read(&self, arguments: &[&str], path: OsString) -> Result<String> {
        let output = self.run(arguments, Some(path))?;
        if !output.status.success() {
            bail!(
                "git {} failed: {}",
                arguments.first().copied().unwrap_or_default(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        String::from_utf8(output.stdout).map_err(|_| anyhow!("git printed text that is not UTF-8"))
    }
}

fn beside(file: &Path, prefix: &str) -> Result<OsString> {
    let name = file
        .file_name()
        .ok_or_else(|| anyhow!("{} names no file", file.display()))?;
    let mut path = OsString::from(prefix);
    path.push("./");
    path.push(name);
    Ok(path)
}

impl History for Git {
    fn base(&self) -> &str {
        &self.base
    }

    fn base_version(&self, file: &Path) -> Result<Option<String>> {
        let listing = self.read(
            &["ls-tree", "--name-only", &self.base, "--"],
            beside(file, "")?,
        )?;
        if listing.trim().is_empty() {
            return Ok(None);
        }
        self.read(&["show"], beside(file, &format!("{}:", self.base))?)
            .map(Some)
    }

    fn on_base_since(&self, file: &Path, text: &str) -> Result<Option<CivilDate>> {
        let added = format!("-S{text}");
        let date = self.read(
            &[
                "log",
                "-1",
                "--first-parent",
                &added,
                "--date=format-local:%Y-%m-%d",
                "--format=%cd",
                &self.base,
                "--",
            ],
            beside(file, "")?,
        )?;
        Ok(CivilDate::parse(date.trim()))
    }
}
