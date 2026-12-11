use std::{path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new};

#[test]
fn a_generated_backend_has_a_tagged_runbook_for_every_alert() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&NewOptions {
        name: "triaged".to_owned(),
        directory: parent.path().to_path_buf(),
        components: Components::from([Component::Backend]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })?;
    let output = run(&root)?;
    assert_eq!(output, "runbooks: ok\n");
    Ok(())
}

fn run(root: &Path) -> Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "runbooks", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    let stdout = String::from_utf8(output.stdout)?;
    ensure!(code == 0, "{stdout}");
    Ok(stdout)
}
