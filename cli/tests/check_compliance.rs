use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};

const FINDINGS_EXIT: i32 = 1;
const CATALOG: &str = "compliance/controls.toml";
const OSCAL: &str = "compliance/oscal/component-definition.json";

const HEADER: &str = r#"
[catalog]
title = "Test controls"
description = "Controls for the compliance rule tests."
revision = "1"
last_modified = "2026-12-01T00:00:00Z"

[frameworks.gdpr]
title = "GDPR"
source = "https://eur-lex.europa.eu/eli/reg/2016/679/oj"
"#;

const GATE: &str = "#!/bin/sh\nstep_osv() { osv-scanner scan; }\n";
const TEST_FILE: &str = "#[test]\nfn owner_is_in_the_where_clause() {}\n";

fn baukit(arguments: &[&str]) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(arguments)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((
        code,
        format!(
            "{}{}",
            String::from_utf8(output.stdout)?,
            String::from_utf8(output.stderr)?
        ),
    ))
}

fn check(root: &Path) -> Result<(i32, String)> {
    let root_text = root.to_str().context("non-UTF-8 temp path")?;
    baukit(&["check", "compliance", "--root", root_text])
}

fn render(root: &Path) -> Result<(i32, String)> {
    let root_text = root.to_str().context("non-UTF-8 temp path")?;
    baukit(&["compliance", "oscal", "--root", root_text])
}

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file, content)?;
    Ok(())
}

fn control(enforced_by: &str) -> String {
    format!(
        r#"{HEADER}
[[control]]
id = "BK-01"
title = "Owner-scoped SQL"
statement = "Queries on tenant data filter by owner."
enforced_by = [{enforced_by}]
mappings = {{ gdpr = ["Art. 32(1)(b)"] }}
"#
    )
}

fn repository(enforced_by: &str) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    write(root.path(), "scripts/ci-gate.sh", GATE)?;
    write(root.path(), "crates/db/tests/owner.rs", TEST_FILE)?;
    write(root.path(), "SECURITY.md", "# Security\n")?;
    write(root.path(), CATALOG, &control(enforced_by))?;
    Ok(root)
}

fn assert_fails(root: &Path, expected: &str) -> Result<()> {
    let (code, output) = check(root)?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(expected), "{output}");
    Ok(())
}

const RESOLVING: &str = r#"{ step = "osv" }, { file = "SECURITY.md" }, { test = "crates/db/tests/owner.rs", name = "owner_is_in_the_where_clause" }"#;

#[test]
fn a_repository_without_a_catalog_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (code, output) = check(root.path())?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "compliance: ok\n");
    Ok(())
}

#[test]
fn resolving_references_with_a_fresh_oscal_file_pass() -> Result<()> {
    let root = repository(RESOLVING)?;
    let (code, output) = render(root.path())?;
    ensure!(code == 0, "{output}");
    let (code, output) = check(root.path())?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "compliance: ok\n");
    Ok(())
}

#[test]
fn a_missing_oscal_file_fails() -> Result<()> {
    let root = repository(RESOLVING)?;
    assert_fails(root.path(), &format!("{OSCAL}: missing or stale"))
}

#[test]
fn a_stale_oscal_file_fails() -> Result<()> {
    let root = repository(RESOLVING)?;
    ensure!(render(root.path())?.0 == 0);
    let catalog = fs::read_to_string(root.path().join(CATALOG))?;
    write(
        root.path(),
        CATALOG,
        &catalog.replace("Owner-scoped SQL", "Owner scoped queries"),
    )?;
    assert_fails(root.path(), "missing or stale")?;
    let root_text = root.path().to_str().context("non-UTF-8 temp path")?;
    let (code, output) = baukit(&["compliance", "oscal", "--check", "--root", root_text])?;
    ensure!(code != 0, "{output}");
    ensure!(output.contains("is stale"), "{output}");
    Ok(())
}

#[test]
fn an_unknown_gate_step_fails() -> Result<()> {
    let root = repository(r#"{ step = "dependency-scan" }"#)?;
    assert_fails(
        root.path(),
        "BK-01: no gate script defines step `dependency-scan`",
    )
}

#[test]
fn a_missing_file_fails() -> Result<()> {
    let root = repository(r#"{ file = "deploy/policies/verify-images.yaml" }"#)?;
    assert_fails(
        root.path(),
        "BK-01: file `deploy/policies/verify-images.yaml` does not exist",
    )
}

#[test]
fn a_path_outside_the_repository_fails() -> Result<()> {
    let root = repository(r#"{ file = "../SECURITY.md" }"#)?;
    assert_fails(root.path(), "must be a relative path inside the repository")
}

#[test]
fn a_missing_test_name_fails() -> Result<()> {
    let root =
        repository(r#"{ test = "crates/db/tests/owner.rs", name = "owner_is_checked_in_rust" }"#)?;
    assert_fails(
        root.path(),
        "`crates/db/tests/owner.rs` defines no test `owner_is_checked_in_rust`",
    )
}

#[test]
fn a_missing_test_file_fails() -> Result<()> {
    let root = repository(r#"{ test = "crates/db/tests/gone.rs", name = "anything" }"#)?;
    assert_fails(root.path(), "file `crates/db/tests/gone.rs` does not exist")
}

#[test]
fn an_undeclared_framework_fails() -> Result<()> {
    let root = repository(RESOLVING)?;
    let catalog = fs::read_to_string(root.path().join(CATALOG))?;
    write(
        root.path(),
        CATALOG,
        &catalog.replace("gdpr = [", "hipaa = ["),
    )?;
    assert_fails(root.path(), "BK-01 maps to undeclared framework `hipaa`")
}

#[test]
fn a_duplicate_control_id_fails() -> Result<()> {
    let root = repository(RESOLVING)?;
    let catalog = fs::read_to_string(root.path().join(CATALOG))?;
    let second = catalog
        .split_once("[[control]]")
        .map(|(_, control)| control)
        .context("no control")?;
    write(
        root.path(),
        CATALOG,
        &format!("{catalog}\n[[control]]{second}"),
    )?;
    assert_fails(root.path(), "BK-01 is defined twice")
}

#[test]
fn the_baukit_catalog_passes() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("cli has no parent")?;
    let (code, output) = check(root)?;
    ensure!(code == 0, "{output}");
    Ok(())
}

fn with_crypto(crypto: &str) -> Result<tempfile::TempDir> {
    let root = repository(RESOLVING)?;
    let catalog = fs::read_to_string(root.path().join(CATALOG))?;
    write(root.path(), CATALOG, &format!("{catalog}\n{crypto}"))?;
    Ok(root)
}

fn crypto(name: &str, file: &str, quantum: &str, controls: &str) -> String {
    format!(
        r#"
[[crypto]]
name = "{name}"
algorithm = "HMAC-SHA256"
file = "{file}"
quantum = "{quantum}"
plan = "Symmetric MAC with a 256-bit key."
controls = [{controls}]
"#
    )
}

#[test]
fn a_resolving_crypto_use_passes() -> Result<()> {
    let root = with_crypto(&crypto(
        "Webhooks",
        "SECURITY.md",
        "resistant",
        r#""BK-01""#,
    ))?;
    ensure!(render(root.path())?.0 == 0, "oscal render failed");
    let (code, output) = check(root.path())?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn a_crypto_use_in_a_missing_file_fails() -> Result<()> {
    let root = with_crypto(&crypto("Webhooks", "src/gone.rs", "resistant", ""))?;
    assert_fails(
        root.path(),
        "crypto `Webhooks`: file `src/gone.rs` does not exist",
    )
}

#[test]
fn a_crypto_use_naming_an_unknown_control_fails() -> Result<()> {
    let root = with_crypto(&crypto(
        "Webhooks",
        "SECURITY.md",
        "resistant",
        r#""BK-99""#,
    ))?;
    assert_fails(
        root.path(),
        "crypto `Webhooks` names unknown control `BK-99`",
    )
}

#[test]
fn a_duplicate_crypto_use_fails() -> Result<()> {
    let entry = crypto("Webhooks", "SECURITY.md", "resistant", "");
    let root = with_crypto(&format!("{entry}{entry}"))?;
    assert_fails(root.path(), "crypto `Webhooks` is defined twice")
}

#[test]
fn an_unknown_quantum_rating_fails() -> Result<()> {
    let root = with_crypto(&crypto("Webhooks", "SECURITY.md", "probably", ""))?;
    let (code, output) = check(root.path())?;
    ensure!(code != 0, "{output}");
    ensure!(output.contains("unknown variant `probably`"), "{output}");
    Ok(())
}
