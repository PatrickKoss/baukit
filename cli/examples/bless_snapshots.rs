//! Regenerates the golden trees in `tests/snapshots/`. Run with `cargo run --example bless_snapshots`.
//! Prints every added, removed and changed path, with a line diff where a body is stored.
use std::{fs, path::PathBuf};

use anyhow::{Context, Result};
use baukit_cli::{NewOptions, generate_new};

#[path = "../tests/support/snapshot_flavors.rs"]
mod snapshot_flavors;

#[path = "../tests/support/snapshot_tree.rs"]
mod snapshot_tree;

#[path = "../tests/support/snapshot_wiring.rs"]
mod snapshot_wiring;

#[path = "../tests/support/snapshot_compliance.rs"]
mod snapshot_compliance;

use snapshot_compliance::{COMPLIANCE_FLAVORS, compliance_snapshot_dir, render_compliance};
use snapshot_flavors::snapshot_flavors;
use snapshot_tree::{
    bodies_snapshot_path, read_tree, render_bodies, render_hash_snapshot, tree_report,
    tree_snapshot_path,
};
use snapshot_wiring::{render_wiring_snapshot, wiring_snapshot_path};

/// Rewrites the snapshots of one flavor and returns the target plus what changed.
fn bless(name: &str, options: &NewOptions) -> Result<(PathBuf, Option<String>)> {
    let root = generate_new(options)?;
    let tree = read_tree(&root)?;
    let report = tree_report(name, &tree)?;
    let target = tree_snapshot_path(name);
    fs::write(&target, render_hash_snapshot(&tree))
        .with_context(|| format!("write {}", target.display()))?;
    let bodies = bodies_snapshot_path(name);
    fs::write(&bodies, render_bodies(&tree))
        .with_context(|| format!("write {}", bodies.display()))?;
    if let Some(wiring) = render_wiring_snapshot(&root)? {
        let path = wiring_snapshot_path(name);
        fs::write(&path, wiring).with_context(|| format!("write {}", path.display()))?;
    }
    if COMPLIANCE_FLAVORS.contains(&name) {
        let directory = compliance_snapshot_dir(name);
        if directory.exists() {
            fs::remove_dir_all(&directory)?;
        }
        render_compliance(&root, &directory)?;
    }
    Ok((target, report))
}

#[expect(
    clippy::print_stdout,
    reason = "developer tool output: names each snapshot file it rewrote and what changed"
)]
fn main() -> Result<()> {
    let parent = tempfile::tempdir()?;
    for (name, options) in snapshot_flavors(parent.path()) {
        let (target, report) = bless(name, &options)?;
        print!("{}", report.unwrap_or_default());
        println!("blessed {}", target.display());
        fs::remove_dir_all(parent.path().join(&options.name))?;
    }
    Ok(())
}

#[test]
fn snapshot_paths_use_the_cli_manifest_directory() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    assert_eq!(
        tree_snapshot_path("backend"),
        directory.join("backend.tree")
    );
    assert_eq!(
        bodies_snapshot_path("backend"),
        directory.join("backend.bodies")
    );
}
