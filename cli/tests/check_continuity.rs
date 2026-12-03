use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new, read_manifest};

const FINDINGS_EXIT: i32 = 1;
const BACKEND: &str = "[capabilities]\nbackend = true\n";

fn check_with(manifest: &str) -> Result<(i32, String)> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("baukit.toml"), manifest)?;
    run(root.path())
}

fn run(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "continuity", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn assert_fails(manifest: &str, expected: &str) -> Result<()> {
    let (code, output) = check_with(manifest)?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(output.contains(expected), "{output}");
    Ok(())
}

#[test]
fn a_backend_with_objectives_passes() -> Result<()> {
    let (code, output) = check_with(&format!(
        "{BACKEND}\n[continuity]\nrto = \"2h\"\nrpo = \"5m\"\n"
    ))?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "continuity: ok\n");
    Ok(())
}

#[test]
fn a_backend_without_objectives_fails() -> Result<()> {
    assert_fails(
        BACKEND,
        "the backend runs PostgreSQL but `[continuity]` is missing",
    )
}

#[test]
fn a_product_without_a_backend_needs_no_objectives() -> Result<()> {
    let (code, output) = check_with("[capabilities]\nbackend = false\nweb = true\n")?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn a_directory_without_a_manifest_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (code, output) = run(root.path())?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn a_duration_without_a_unit_fails() -> Result<()> {
    assert_fails(
        &format!("{BACKEND}\n[continuity]\nrto = \"4\"\nrpo = \"15m\"\n"),
        "duration `4` needs a unit",
    )
}

#[test]
fn a_missing_rpo_fails() -> Result<()> {
    assert_fails(
        &format!("{BACKEND}\n[continuity]\nrto = \"4h\"\n"),
        "missing field `rpo`",
    )
}

#[test]
fn a_zero_rto_fails() -> Result<()> {
    assert_fails(
        &format!("{BACKEND}\n[continuity]\nrto = \"0m\"\nrpo = \"0s\"\n"),
        "continuity.rto must be longer than 0s",
    )
}

fn generated(components: &[Component]) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "steady".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from_iter(components.iter().copied()),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })?;
    Ok((parent, root))
}

#[test]
fn a_generated_backend_gets_default_objectives_and_a_runbook() -> Result<()> {
    let (_parent, root) = generated(&[Component::Backend])?;
    let continuity = read_manifest(&root)?
        .continuity
        .context("a generated backend has `[continuity]`")?;
    assert_eq!(continuity.rto.to_string(), "4h");
    assert_eq!(continuity.rpo.to_string(), "15m");
    ensure!(root.join("docs/runbooks/disaster-recovery.md").is_file());
    let (code, output) = run(&root)?;
    ensure!(code == 0, "{output}");
    Ok(())
}

#[test]
fn a_generated_web_product_has_no_objectives() -> Result<()> {
    let (_parent, root) = generated(&[Component::Web])?;
    ensure!(read_manifest(&root)?.continuity.is_none());
    let (code, output) = run(&root)?;
    ensure!(code == 0, "{output}");
    Ok(())
}
