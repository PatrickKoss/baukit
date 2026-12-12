use std::{fs, path::Path};

use baukit_cli::generate_new;

#[path = "support/snapshot_flavors.rs"]
mod snapshot_flavors;
#[path = "support/snapshot_wiring.rs"]
mod snapshot_wiring;

use snapshot_flavors::snapshot_flavors;
use snapshot_wiring::{render_wiring_snapshot, wiring_snapshot_path};

#[test]
fn rendered_api_rate_limit_and_auth_wiring_match_the_snapshots() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut changed = Vec::new();
    for (name, options) in snapshot_flavors(parent.path()) {
        let root = generate_new(&options)?;
        let actual = render_wiring_snapshot(&root)?;
        let path = wiring_snapshot_path(name);
        let expected = fs::read_to_string(&path).ok();
        if actual != expected {
            changed.push(name);
        }
        fs::remove_dir_all(&root)?;
    }
    assert!(
        changed.is_empty(),
        "wiring changed for {changed:?}; review the diff after `cargo run --example bless_snapshots`"
    );
    Ok(())
}

const PROCESSES: [&str; 2] = ["api.rs", "worker.rs"];

/// `connect_database` starts the refresh of the database login. A process that connects with
/// `baukit_ops` itself would keep the login it started with.
#[test]
fn every_long_running_process_connects_with_the_refreshing_pool() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let mut checked = Vec::new();
    for (name, options) in snapshot_flavors(parent.path()) {
        let root = generate_new(&options)?;
        for (process, source) in process_sources(&root)? {
            assert!(
                source.contains("connect_database(") && source.contains("spawn_secret_reload("),
                "{name}: {process} does not follow a rotated database login"
            );
            assert!(
                !source.contains("connect_with_backoff") && !source.contains("connect_pool_lazy"),
                "{name}: {process} builds a pool that nothing refreshes"
            );
            checked.push(process);
        }
        fs::remove_dir_all(&root)?;
    }
    for process in PROCESSES {
        assert!(checked.contains(&process), "no flavor has {process}");
    }
    Ok(())
}

fn process_sources(root: &Path) -> anyhow::Result<Vec<(&'static str, String)>> {
    let mut sources = Vec::new();
    let crates = root.join("backend/crates");
    if !crates.is_dir() {
        return Ok(sources);
    }
    for entry in fs::read_dir(crates)? {
        let bin = entry?.path().join("src/bin");
        for process in PROCESSES {
            let path = bin.join(process);
            if path.is_file() {
                sources.push((process, fs::read_to_string(path)?));
            }
        }
    }
    Ok(sources)
}
