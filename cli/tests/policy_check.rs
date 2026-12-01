//! `baukit policy check` on a generated product, with the pinned helm, kustomize and kyverno from
//! `scripts/install-deploy-tools.sh` (the `cli-policy-tests` gate step installs them).
#![cfg(test)]
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const TOOLS: [&str; 3] = ["helm", "kustomize", "kyverno"];

fn baukit_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn tools_path() -> Result<String> {
    let tools =
        env::var_os("BAUKIT_TOOLS_DIR").map_or_else(|| baukit_root().join(".tools"), PathBuf::from);
    let bin = tools.join("bin");
    for tool in TOOLS {
        ensure!(
            bin.join(tool).is_file(),
            "{} has no {tool}; run scripts/install-deploy-tools.sh --only helm,kustomize,kyverno",
            bin.display()
        );
    }
    let path = env::var_os("PATH").unwrap_or_default();
    let joined = env::join_paths([bin].into_iter().chain(env::split_paths(&path)))?;
    joined
        .into_string()
        .map_err(|_| anyhow::anyhow!("PATH is not UTF-8"))
}

fn platform_product(parent: &Path) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "policy-app".to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from([
            Component::Backend,
            Component::Worker,
            Component::Web,
            Component::Platform,
        ]),
        auth: Some(AuthProvider::Oidc),
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })
}

fn policy_check(product: &Path, baukit: &Path) -> Result<(Option<i32>, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["policy", "check", "--root"])
        .arg(product)
        .arg("--baukit-root")
        .arg(baukit)
        .env("PATH", tools_path()?)
        .env_remove("BAUKIT_ROOT")
        .output()
        .context("running baukit policy check")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.code(), text))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[test]
fn policy_check_generated_platform_product_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    for profile in ["values", "production", "testing"] {
        assert!(
            output.contains(&format!("policy check: {profile} passed ")),
            "{output}"
        );
    }
    assert!(output.contains("policy check: 3 renders pass"), "{output}");
    assert!(!output.contains("FAIL "), "{output}");
    Ok(())
}

#[test]
fn policy_check_replicated_production_without_a_pdb_fails() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let baukit = tempfile::tempdir()?;
    let chart = baukit.path().join("deploy/chart/baukit-app");
    copy_dir(&baukit_root().join("deploy/chart/baukit-app"), &chart)?;
    fs::remove_file(chart.join("templates/pdb.yaml"))?;
    let (code, output) = policy_check(&product, baukit.path())?;
    assert_eq!(code, Some(1), "{output}");
    let pdb_failures: Vec<&str> = output
        .lines()
        .filter(|line| line.starts_with("FAIL production: bundle-pdb-for-replicated: Deployment/"))
        .collect();
    assert_eq!(pdb_failures.len(), 2, "{output}");
    assert!(
        !output.contains("FAIL testing: bundle-pdb-for-replicated"),
        "one replica needs no PDB: {output}"
    );
    Ok(())
}

#[test]
fn policy_check_values_without_network_policies_fail() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let values = product.join("deploy/values.yaml");
    let text = fs::read_to_string(&values)?;
    fs::write(
        &values,
        format!("{text}\nnetworkPolicy:\n  enabled: false\n"),
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains(
            "FAIL values: bundle-workload-netpol: Deployment/product/policy-app-baukit-app-api"
        ),
        "{output}"
    );
    assert!(!output.contains("FAIL production: "), "{output}");
    Ok(())
}

#[test]
fn policy_check_product_without_deploy_values_is_skipped() -> Result<()> {
    let product = tempfile::tempdir()?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("skipped, the product has no deploy/values.yaml"),
        "{output}"
    );
    Ok(())
}

#[test]
fn policy_check_missing_baukit_root_is_a_setup_error() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let (code, output) = policy_check(&product, parent.path())?;
    assert_eq!(code, Some(2), "{output}");
    assert!(
        output.contains("has no deploy/chart/baukit-app/Chart.yaml"),
        "{output}"
    );
    Ok(())
}
