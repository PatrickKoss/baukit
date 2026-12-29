//! `platform-map.lock`: the commit of every app that the map was drawn from. Without it each push
//! to an app would change the map of a GitOps repository that nobody touched.

use std::{collections::BTreeMap, fs, io, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

/// The file in the root of the GitOps repository.
pub const LOCK_FILE: &str = "platform-map.lock";
const LOCK_VERSION: u32 = 1;
const HEADER: &str = "# The revision of every repository that the platform map was drawn from.\n\
                      # `baukit platform architecture` writes this file.\n\n";
const REVISION_LENGTHS: [usize; 2] = [40, 64];

/// One revision per repository and Git reference.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    revisions: BTreeMap<(String, String), String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    version: u32,
    #[serde(default, rename = "source", skip_serializing_if = "Vec::is_empty")]
    sources: Vec<LockedSource>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockedSource {
    repository: String,
    reference: String,
    revision: String,
}

impl Lock {
    /// Reads the lock of the GitOps repository. A missing file is an empty lock.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or is no lock.
    pub fn read(root: &Path) -> Result<Self> {
        let path = root.join(LOCK_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Self::from_toml(&text).with_context(|| format!("in {}", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// # Errors
    ///
    /// Fails on a file of another version, an unknown field, a revision that is no commit hash, and
    /// a reference that is locked twice.
    pub fn from_toml(text: &str) -> Result<Self> {
        let file: LockFile = toml::from_str(text).context("parsing the platform map lock")?;
        ensure!(
            file.version == LOCK_VERSION,
            "the platform map lock has version {}, this baukit reads version {LOCK_VERSION}",
            file.version
        );
        let mut lock = Self::default();
        for source in file.sources {
            ensure!(
                is_revision(&source.revision),
                "{} is locked to `{}`, which is no commit hash",
                source.repository,
                source.revision
            );
            ensure!(
                lock.revision(&source.repository, &source.reference)
                    .is_none(),
                "{} is locked twice at {}",
                source.repository,
                source.reference
            );
            lock.set(&source.repository, &source.reference, &source.revision);
        }
        Ok(lock)
    }

    /// The text of the file, sorted by repository and reference.
    ///
    /// # Errors
    ///
    /// Fails when the lock cannot be written as TOML.
    pub fn to_toml(&self) -> Result<String> {
        let file = LockFile {
            version: LOCK_VERSION,
            sources: self
                .revisions
                .iter()
                .map(|((repository, reference), revision)| LockedSource {
                    repository: repository.clone(),
                    reference: reference.clone(),
                    revision: revision.clone(),
                })
                .collect(),
        };
        let body = toml::to_string(&file).context("writing the platform map lock")?;
        Ok(format!("{HEADER}{body}"))
    }

    #[must_use]
    pub fn revision(&self, repository: &str, reference: &str) -> Option<&str> {
        self.revisions
            .get(&(repository.to_owned(), reference.to_owned()))
            .map(String::as_str)
    }

    pub(super) fn set(&mut self, repository: &str, reference: &str, revision: &str) {
        self.revisions.insert(
            (repository.to_owned(), reference.to_owned()),
            revision.to_owned(),
        );
    }
}

pub(super) fn is_revision(text: &str) -> bool {
    REVISION_LENGTHS.contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222222222222222222222222222222222222";

    #[test]
    fn the_file_is_the_same_whatever_the_order() -> Result<()> {
        let mut lock = Lock::default();
        lock.set("git.example/acme/orders", "refs/heads/main", FIRST);
        lock.set("git.example/acme/billing", "refs/tags/v1", SECOND);
        let mut reversed = Lock::default();
        reversed.set("git.example/acme/billing", "refs/tags/v1", SECOND);
        reversed.set("git.example/acme/orders", "refs/heads/main", FIRST);
        let text = lock.to_toml()?;
        assert_eq!(text, reversed.to_toml()?);
        assert_eq!(Lock::from_toml(&text)?, lock);
        assert_eq!(
            text.strip_prefix(HEADER),
            Some(
                format!(
                    "version = 1\n\n\
                     [[source]]\n\
                     repository = \"git.example/acme/billing\"\n\
                     reference = \"refs/tags/v1\"\n\
                     revision = \"{SECOND}\"\n\n\
                     [[source]]\n\
                     repository = \"git.example/acme/orders\"\n\
                     reference = \"refs/heads/main\"\n\
                     revision = \"{FIRST}\"\n"
                )
                .as_str()
            )
        );
        Ok(())
    }

    #[test]
    fn rejects_a_lock_it_cannot_trust() {
        let source = |revision: &str| {
            format!(
                "[[source]]\nrepository = \"a\"\nreference = \"b\"\nrevision = \"{revision}\"\n"
            )
        };
        for (text, reason) in [
            ("version = 2\n".to_owned(), "version 2"),
            (
                format!("version = 1\n{}", source("--output=x")),
                "no commit hash",
            ),
            (
                format!("version = 1\n{}{}", source(FIRST), source(SECOND)),
                "locked twice",
            ),
            ("version = 1\nextra = 1\n".to_owned(), "parsing"),
        ] {
            let error = Lock::from_toml(&text).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_lock() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(Lock::read(root.path())?, Lock::default());
        Ok(())
    }
}
