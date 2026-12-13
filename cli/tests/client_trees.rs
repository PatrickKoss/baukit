use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use baukit_cli::{
    Component, Components, NewOptions, QualityProfile, generate_new, security_txt::CivilDate,
};

/// Files that `scripts/generated-fixture-gate.sh` leaves out of the same comparison.
const COVERED_BY_OTHER_CHECKS: [&str; 2] = ["privacy-manifest.json", "qa"];

fn generate(parent: &Path, components: &[Component]) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "fixture".to_owned(),
        directory: parent.to_path_buf(),
        components: components.iter().copied().collect::<Components>(),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: CivilDate::new(2026, 1, 15).ok(),
    })
}

fn read_files(root: &Path, directory: &Path, files: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if COVERED_BY_OTHER_CHECKS
            .iter()
            .any(|name| entry.file_name() == *name)
        {
            continue;
        }
        if path.is_dir() {
            read_files(root, &path, files)?;
        } else {
            let relative = path.strip_prefix(root)?;
            files.insert(
                relative.to_str().context("UTF-8 path")?.to_owned(),
                fs::read(&path)?,
            );
        }
    }
    Ok(())
}

fn differing_files(left: &Path, right: &Path) -> Result<Vec<String>> {
    let mut left_files = BTreeMap::new();
    let mut right_files = BTreeMap::new();
    read_files(left, left, &mut left_files)?;
    read_files(right, right, &mut right_files)?;
    Ok(left_files
        .keys()
        .chain(
            right_files
                .keys()
                .filter(|name| !left_files.contains_key(*name)),
        )
        .filter(|name| left_files.get(*name) != right_files.get(*name))
        .cloned()
        .collect())
}

#[test]
fn a_single_component_generates_the_tree_it_has_in_the_combined_product() -> Result<()> {
    let combined_parent = tempfile::tempdir()?;
    let combined = generate(
        combined_parent.path(),
        &[Component::Backend, Component::Web, Component::Mobile],
    )?;
    for (component, directory) in [
        (Component::Backend, "backend"),
        (Component::Web, "web"),
        (Component::Mobile, "mobile"),
    ] {
        let parent = tempfile::tempdir()?;
        let single = generate(parent.path(), &[component])?;
        assert_eq!(
            differing_files(&single.join(directory), &combined.join(directory))?,
            Vec::<String>::new(),
            "{directory}/ differs between the single and the combined product"
        );
    }
    Ok(())
}
