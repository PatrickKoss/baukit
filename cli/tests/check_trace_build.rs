use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result};

const CLEAN_EXIT: i32 = 0;
const FINDINGS_EXIT: i32 = 1;

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "trace-build", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    Ok(())
}

const DOCKERFILE: &str = "FROM rust AS build\nARG BAUKIT_TRACE_VALIDATION=0\nRUN if [ \"$BAUKIT_TRACE_VALIDATION\" = 1 ]; then cargo build --features trace-validation; fi\n";

#[test]
fn a_release_workflow_that_sets_the_arg_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "backend/Dockerfile", DOCKERFILE)?;
    write(
        root.path(),
        ".github/workflows/release.yml",
        "jobs:\n  image:\n    steps:\n      - uses: docker/build-push-action\n        with:\n          build-args: |\n            BAUKIT_TRACE_VALIDATION=1\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(
        stdout.contains(".github/workflows/release.yml:7:"),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_dockerfile_that_defaults_the_arg_on_fails() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "backend/Dockerfile",
        &DOCKERFILE.replace("=0", "=1"),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains("backend/Dockerfile:2:"), "{stdout}");
    Ok(())
}

#[test]
fn the_compose_trace_profile_and_an_off_dockerfile_pass() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(root.path(), "backend/Dockerfile", DOCKERFILE)?;
    write(
        root.path(),
        "compose.yaml",
        "services:\n  worker-1:\n    build:\n      args:\n        BAUKIT_TRACE_VALIDATION: \"1\"\n",
    )?;
    write(root.path(), ".github/workflows/release.yml", "jobs: {}\n")?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}
