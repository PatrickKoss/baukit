use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::policy::{documents, kind_of, name_of};

/// Which file of a repository holds which object, before any tool renders it.
#[derive(Default)]
pub struct Files {
    found: Vec<(String, String, String)>,
}

impl Files {
    pub fn read(root: &Path) -> Result<Self> {
        let mut files = Self::default();
        let mut open = vec![root.to_owned()];
        while let Some(folder) = open.pop() {
            for entry in fs::read_dir(&folder).context("reading a folder of a source")? {
                let entry = entry.context("reading a folder of a source")?;
                let kind = entry.file_type().context("reading a folder of a source")?;
                let is_hidden = entry.file_name().to_string_lossy().starts_with('.');
                if kind.is_dir() && !is_hidden {
                    open.push(entry.path());
                } else if kind.is_file() {
                    files.add(root, &entry.path());
                }
            }
        }
        Ok(files)
    }

    fn add(&mut self, root: &Path, path: &PathBuf) {
        let is_yaml = path
            .extension()
            .is_some_and(|extension| extension == "yaml" || extension == "yml");
        let Some(relative) = path.strip_prefix(root).ok().filter(|_| is_yaml) else {
            return;
        };
        let text = fs::read_to_string(path).unwrap_or_default();
        for object in documents(&text).unwrap_or_default() {
            self.found.push((
                kind_of(&object).to_owned(),
                name_of(&object).to_owned(),
                relative.display().to_string(),
            ));
        }
    }

    /// The one file that holds the object. One below `folder` goes before the others, and `None`
    /// means that no file or several do.
    pub fn of(&self, kind: &str, name: &str, folder: &str) -> Option<String> {
        let all = || {
            self.found
                .iter()
                .filter(|(found, own, _)| found == kind && own == name)
                .map(|(_, _, file)| file)
        };
        let near: Vec<&String> = all()
            .filter(|file| Path::new(file).starts_with(folder))
            .collect();
        let candidates = if near.is_empty() {
            all().collect()
        } else {
            near
        };
        match candidates.as_slice() {
            [file] => Some((*file).clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_near_the_folder_wins_and_two_are_no_answer() -> Result<()> {
        let root = tempfile::tempdir()?;
        for folder in ["testing", "staging", "shared"] {
            fs::create_dir(root.path().join(folder))?;
        }
        let write = |file: &str, name: &str| {
            fs::write(
                root.path().join(file),
                format!("kind: Widget\nmetadata: {{name: {name}}}\n"),
            )
        };
        write("testing/widget.yaml", "main")?;
        write("staging/widget.yaml", "main")?;
        write("shared/other.yaml", "other")?;
        let files = Files::read(root.path())?;
        let of = |name, folder| files.of("Widget", name, folder);
        assert_eq!(
            of("main", "testing").as_deref(),
            Some("testing/widget.yaml")
        );
        assert_eq!(of("other", "testing").as_deref(), Some("shared/other.yaml"));
        assert_eq!(of("main", "shared"), None);
        assert_eq!(of("missing", "testing"), None);
        Ok(())
    }
}
