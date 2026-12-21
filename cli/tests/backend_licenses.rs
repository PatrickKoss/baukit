use std::fs;

use anyhow::{Context, Result};
use baukit_cli::{Component, NewOptions, QualityProfile, generate_new, security_txt::CivilDate};
use toml::Value;

fn generated_license_allow_list() -> Result<Vec<String>> {
    let directory = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "fixture".to_owned(),
        directory: directory.path().to_path_buf(),
        components: [Component::Backend].into_iter().collect(),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: CivilDate::new(2026, 1, 15).ok(),
    })?;
    let config: Value = toml::from_str(&fs::read_to_string(root.join("backend/deny.toml"))?)?;
    config["licenses"]["allow"]
        .as_array()
        .context("licenses.allow is an array")?
        .iter()
        .map(|license| Ok(license.as_str().context("a license expression")?.to_owned()))
        .collect()
}

#[test]
fn backend_allows_apache_with_the_llvm_exception() -> Result<()> {
    let allowed = generated_license_allow_list()?;
    assert!(
        allowed.contains(&"Apache-2.0 WITH LLVM-exception".to_owned()),
        "{allowed:?}"
    );
    Ok(())
}
