use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// Read access to a product's files, by product-relative path with `/` separators.
pub trait ProductFiles {
    /// The file's text, or `None` when it does not exist.
    ///
    /// # Errors
    ///
    /// Fails when the file exists but cannot be read as UTF-8.
    fn read(&self, path: &str) -> Result<Option<String>>;

    /// Every file below `dir`, sorted.
    ///
    /// # Errors
    ///
    /// Fails when a directory cannot be listed.
    fn list(&self, dir: &str) -> Result<Vec<String>>;
}

/// A product checked out on disk.
pub struct DiskFiles<'a> {
    root: &'a Path,
}

impl<'a> DiskFiles<'a> {
    #[must_use]
    pub const fn new(root: &'a Path) -> Self {
        Self { root }
    }

    fn walk(&self, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| format!("could not list {}", dir.display()));
            }
        };
        for entry in entries {
            let entry = entry.with_context(|| format!("could not list {}", dir.display()))?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                self.walk(&path, out)?;
            } else if let Ok(relative) = path.strip_prefix(self.root) {
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
        Ok(())
    }
}

impl ProductFiles for DiskFiles<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        let full = self.root.join(path);
        match fs::read_to_string(&full) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("could not read {}", full.display())),
        }
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        self.walk(&self.root.join(dir), &mut out)?;
        out.sort();
        Ok(out)
    }
}

/// The files `baukit new` is about to write.
pub struct RenderedTree<'a> {
    files: &'a BTreeMap<PathBuf, Vec<u8>>,
}

impl<'a> RenderedTree<'a> {
    #[must_use]
    pub const fn new(files: &'a BTreeMap<PathBuf, Vec<u8>>) -> Self {
        Self { files }
    }
}

impl ProductFiles for RenderedTree<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.files
            .get(Path::new(path))
            .map(|bytes| {
                String::from_utf8(bytes.clone()).with_context(|| format!("{path} is not UTF-8"))
            })
            .transpose()
    }

    fn list(&self, dir: &str) -> Result<Vec<String>> {
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        let mut out: Vec<String> = self
            .files
            .keys()
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .filter(|path| path.starts_with(&prefix))
            .collect();
        out.sort();
        Ok(out)
    }
}
