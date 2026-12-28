use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new};

const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

/// Every `@baukit/*` package that another one installs as a dependency.
fn dependencies_between_packages() -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(Path::new(REPOSITORY).join("typescript/packages"))? {
        let path = entry?.path().join("package.json");
        if !path.is_file() {
            continue;
        }
        let manifest: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        let dependencies = manifest["dependencies"].as_object();
        names.extend(
            dependencies
                .into_iter()
                .flat_map(|group| group.keys())
                .filter(|name| name.starts_with("@baukit/"))
                .cloned(),
        );
    }
    Ok(names)
}

#[test]
fn a_product_on_a_checkout_takes_no_package_of_ours_from_npm() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "demo".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Mobile, Component::Web]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(REPOSITORY).join("rust")),
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })?;
    let needed = dependencies_between_packages()?;
    assert!(!needed.is_empty());

    for client in ["mobile", "web"] {
        let path = root.join(client).join("pnpm-workspace.yaml");
        let workspace = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        let missing: Vec<_> = needed
            .iter()
            .filter(|name| !workspace.contains(&format!("'{name}': 'file:")))
            .collect();
        assert!(missing.is_empty(), "{client} takes {missing:?} from npm");
    }
    Ok(())
}
