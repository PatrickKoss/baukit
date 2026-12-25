use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    Component, Components, NewOptions, QualityProfile, TEMPLATE_VERSION, generate_new,
};

const FINDINGS_EXIT: i32 = 1;

fn check_template_files(root: &Path, extra: &[&str]) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "template-files"])
        .args(extra)
        .arg("--root")
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

#[test]
fn fresh_product_passes_and_an_edited_script_fails_even_after_update() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "owned-files".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Backend, Component::Web]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    let manifest = fs::read_to_string(root.join(".baukit/template-files.toml"))?;
    for owned in [
        "scripts/quality-gate.sh",
        "scripts/reconcile-env.py",
        ".github/workflows/ci.yml",
        "docs/quality-gate.md",
        "docs/gate-remote-hosts.md",
        "docs/gate-shared-host.md",
        "web/scripts/build-sw.mjs",
    ] {
        ensure!(
            manifest.contains(&format!("\"{owned}\" = ")),
            "{owned} missing from\n{manifest}"
        );
    }
    ensure!(
        !manifest.contains("\"backend/"),
        "backend code must stay product-owned:\n{manifest}"
    );

    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "template-files: ok\n");

    let gate = root.join("scripts/quality-gate.sh");
    let mut forked = fs::read_to_string(&gate)?;
    forked.push_str("echo product step\n");
    fs::write(&gate, forked)?;
    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        "template-files: scripts/quality-gate.sh: template-owned file differs from the template; move the change into scripts/quality-gate.local.sh and restore the file\ntemplate-files: 1 finding\n"
    );

    let (code, output) = check_template_files(&root, &["--update"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(
        output.contains(&format!(
            "scripts/quality-gate.sh: {STALE}; --update records only the rendered content"
        )),
        "{output}"
    );
    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    Ok(())
}

const STALE: &str = "template-owned file differs from the template render; restore it from the template and move product changes into scripts/quality-gate.local.sh";
const MISSING: &str = "template-owned file is missing; restore it from the template";
const NEW_OWNED_FILE: &str = "scripts/gate_locks.py";

fn backend_product(parent: &Path, name: &str) -> Result<std::path::PathBuf> {
    generate_new(&NewOptions {
        name: name.to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from([Component::Backend]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })
}

/// Drops `path` from disk and from the manifest, like a product that upgraded before the template
/// added it.
fn forget_owned_file(root: &Path, path: &str) -> Result<()> {
    fs::remove_file(root.join(path))?;
    let manifest_path = root.join(".baukit/template-files.toml");
    let manifest = fs::read_to_string(&manifest_path)?;
    let kept: String = manifest
        .lines()
        .filter(|line| !line.starts_with(&format!("\"{path}\" = ")))
        .map(|line| format!("{line}\n"))
        .collect();
    ensure!(kept != manifest, "{path} not in the manifest");
    fs::write(manifest_path, kept)?;
    Ok(())
}

#[test]
fn a_new_owned_file_the_product_never_copied_fails_check_and_update() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path(), "missing-owned")?;
    forget_owned_file(&root, NEW_OWNED_FILE)?;
    let finding = format!("template-files: {NEW_OWNED_FILE}: {MISSING}\n");

    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(output, format!("{finding}template-files: 1 finding\n"));
    let (code, output) = check_template_files(&root, &["--update"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(&finding), "{output}");
    Ok(())
}

#[test]
fn a_missing_actionlint_config_of_the_owned_workflows_fails() -> Result<()> {
    const ACTIONLINT: &str = ".github/actionlint.yaml";
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "missing-actionlint".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Mobile]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    forget_owned_file(&root, ACTIONLINT)?;

    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        format!("template-files: {ACTIONLINT}: {MISSING}\ntemplate-files: 1 finding\n")
    );
    Ok(())
}

#[test]
fn a_stale_copy_an_older_cli_update_recorded_fails() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path(), "stale-owned")?;
    let gate = root.join("scripts/quality-gate.sh");
    let mut stale = fs::read_to_string(&gate)?;
    stale.push_str("echo removed in the next template\n");
    fs::write(&gate, stale)?;
    set_template_version(&root, TEMPLATE_VERSION, "0.0.1")?;
    let (code, output) = check_template_files(&root, &["--update"])?;
    ensure!(code == 0, "{output}");
    set_template_version(&root, "0.0.1", TEMPLATE_VERSION)?;

    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        format!("template-files: scripts/quality-gate.sh: {STALE}\ntemplate-files: 1 finding\n")
    );
    Ok(())
}

fn set_template_version(root: &Path, from: &str, to: &str) -> Result<()> {
    let baukit_toml = root.join("baukit.toml");
    let source = fs::read_to_string(&baukit_toml)?;
    let current = format!("template_version = \"{from}\"");
    ensure!(source.contains(&current), "{source}");
    fs::write(
        &baukit_toml,
        source.replace(&current, &format!("template_version = \"{to}\"")),
    )?;
    Ok(())
}

#[test]
fn product_hook_files_pass() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path(), "hooked-owned")?;
    fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "local_steps() {\n  printf 'product-step fast\\n'\n}\n",
    )?;
    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "template-files: ok\n");
    Ok(())
}

#[test]
fn an_older_template_version_compares_only_the_recorded_hashes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path(), "older-owned")?;
    forget_owned_file(&root, NEW_OWNED_FILE)?;
    set_template_version(&root, TEMPLATE_VERSION, "0.0.1")?;

    for extra in [&[][..], &["--update"][..]] {
        let (code, output) = check_template_files(&root, extra)?;
        ensure!(code == 0, "{output}");
        ensure!(!output.contains(NEW_OWNED_FILE), "{output}");
        ensure!(
            output.contains("template_version 0.0.1 differs from CLI"),
            "{output}"
        );
    }
    Ok(())
}

#[test]
fn stale_template_version_pin_fails_even_after_update() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "stale-pin".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Backend]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    let gate = root.join("scripts/quality-gate.sh");
    let current = format!("cached_baukit_checkout v{TEMPLATE_VERSION}");
    let source = fs::read_to_string(&gate)?;
    let line = source
        .lines()
        .position(|line| line.contains(&current))
        .context("quality-gate.sh lacks the checkout pin")?
        + 1;
    fs::write(
        &gate,
        source.replace(&current, "cached_baukit_checkout v0.0.1"),
    )?;
    let pin = format!(
        "template-files: scripts/quality-gate.sh:{line}: template version pin is 0.0.1, but baukit.toml template_version is {TEMPLATE_VERSION}; re-render the file from template {TEMPLATE_VERSION}\n"
    );

    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(&pin), "{output}");

    let (code, output) = check_template_files(&root, &["--update"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(&pin), "{output}");
    let (code, output) = check_template_files(&root, &[])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    assert_eq!(
        output,
        format!(
            "template-files: scripts/quality-gate.sh: template-owned file differs from the template; move the change into scripts/quality-gate.local.sh and restore the file\n{pin}template-files: 2 findings\n"
        )
    );
    Ok(())
}

#[test]
fn template_literals_that_equal_the_release_version_are_not_pins() -> Result<()> {
    const LOCK_TEST: &str = "scripts/osv-resolved-lock.test.py";
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path(), "literal-pin")?;
    ensure!(root.join(LOCK_TEST).is_file(), "{LOCK_TEST} not rendered");
    for extra in [&[][..], &["--update"][..], &[][..]] {
        let (code, output) = check_template_files(&root, extra)?;
        ensure!(code == 0, "{output}");
        ensure!(!output.contains(LOCK_TEST), "{output}");
    }
    Ok(())
}
