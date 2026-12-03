use std::{path::Path, process::Command};

use anyhow::{Context, Result, bail};

/// Fails unless HEAD of the checkout at `root` is the commit the tag `release` points to.
pub(super) fn require_release(root: &Path, release: &str) -> Result<()> {
    let Some(head) = commit(root, "HEAD")? else {
        bail!("{} has no git commit checked out", root.display());
    };
    let Some(tagged) = commit(root, &format!("refs/tags/{release}"))? else {
        bail!(
            "tag {release} does not exist in this checkout; fetch it with `git fetch origin tag {release}`"
        );
    };
    if head != tagged {
        bail!(
            "HEAD is {head} but tag {release} points to {tagged}; run `git checkout {release}` first"
        );
    }
    Ok(())
}

fn commit(root: &Path, revision: &str) -> Result<Option<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{revision}^{{commit}}"))
        .output()
        .context("running git rev-parse")?;
    if output.status.success() {
        return Ok(Some(String::from_utf8(output.stdout)?.trim().to_owned()));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.trim().is_empty() {
        return Ok(None);
    }
    bail!("git rev-parse {revision}: {}", stderr.trim())
}
