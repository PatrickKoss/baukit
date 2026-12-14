//! `baukit release check` as a release script runs it.
#![cfg(test)]

use std::process::Command;

use anyhow::Result;

#[test]
fn a_directory_without_a_product_fails_the_release() -> Result<()> {
    let empty = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["release", "check", "--root"])
        .arg(empty.path())
        .env_remove("BAUKIT_ROOT")
        .output()?;
    let message = String::from_utf8(output.stderr)?;
    assert!(!output.status.success());
    assert!(message.starts_with("error: "), "{message}");
    Ok(())
}
