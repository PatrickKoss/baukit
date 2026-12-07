use std::{fs, path::Path};

use anyhow::Result;
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new, plan_new};

fn options(directory: &Path, into_existing: bool) -> NewOptions {
    NewOptions {
        name: "dry-run-app".to_owned(),
        directory: directory.to_path_buf(),
        components: Components::from([Component::Backend]),
        auth: None,
        force: false,
        into_existing,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    }
}

fn tree_listing(root: &Path) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path.clone());
            }
            paths.push(path.strip_prefix(root)?.display().to_string());
        }
    }
    paths.sort();
    Ok(paths)
}

#[test]
fn dry_run_lists_added_and_differing_files_and_writes_nothing() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), false))?;
    fs::remove_file(root.join("README.md"))?;
    fs::write(root.join("Makefile"), "product edit\n")?;
    let before = tree_listing(&root)?;

    let plan = plan_new(&options(&root, true))?;

    assert_eq!(
        plan,
        ["differs Makefile", "add README.md"].map(str::to_owned)
    );
    assert_eq!(tree_listing(&root)?, before);
    Ok(())
}

#[test]
fn dry_run_of_an_unchanged_product_is_empty() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), false))?;

    assert!(plan_new(&options(&root, true))?.is_empty());
    Ok(())
}
