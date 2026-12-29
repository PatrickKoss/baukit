use std::{fs, path::Path};

use crate::compliance::inventory::{self, INVENTORY_PATH, Inventory};

const MANIFEST_PATH: &str = "baukit.toml";

/// What the repository of an app says about itself.
#[derive(Debug, Clone, Default)]
pub struct AppFiles {
    /// `[app] name` of its `baukit.toml`, by which other apps name it.
    pub name: Option<String>,
    pub inventory: Option<Inventory>,
}

impl AppFiles {
    /// Reads the files below `folder`. The second part says what could not be read, and quotes
    /// nothing from the files.
    pub(super) fn read(repository: &str, folder: &Path) -> (Self, Vec<String>) {
        let mut gaps = Vec::new();
        let mut unread = |file: &str| {
            gaps.push(format!(
                "{file} of {repository} does not parse, so the map leaves out what it says"
            ));
        };
        let manifest = folder.join(MANIFEST_PATH);
        let name = if manifest.is_file() {
            let name = fs::read_to_string(manifest)
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
                .and_then(|table| Some(table.get("app")?.get("name")?.as_str()?.to_owned()));
            if name.is_none() {
                unread(MANIFEST_PATH);
            }
            name
        } else {
            None
        };
        let inventory = inventory::read(folder).unwrap_or_else(|_| {
            unread(INVENTORY_PATH);
            None
        });
        (Self { name, inventory }, gaps)
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::*;

    #[test]
    fn a_broken_file_is_named_and_not_quoted() -> Result<()> {
        let folder = tempfile::tempdir()?;
        fs::write(
            folder.path().join(MANIFEST_PATH),
            "[app]\nname = \"orders\"\n",
        )?;
        fs::write(folder.path().join(INVENTORY_PATH), "marker-value = [")?;
        let (files, gaps) = AppFiles::read("git.example/acme/orders", folder.path());
        assert_eq!(files.name.as_deref(), Some("orders"));
        assert!(files.inventory.is_none());
        assert_eq!(
            gaps,
            [
                "data-inventory.toml of git.example/acme/orders does not parse, so the map leaves \
              out what it says"
            ]
        );
        Ok(())
    }
}
