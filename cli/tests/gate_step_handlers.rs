#![cfg(all(test, unix))]
use std::{path::Path, process::Command};

use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

fn strict_options(
    parent: &Path,
    components: &[Component],
    auth: Option<AuthProvider>,
) -> NewOptions {
    NewOptions {
        name: "gate-steps".to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from_iter(components.iter().copied()),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    }
}

fn gate(root: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    Ok(Command::new("sh")
        .arg("scripts/quality-gate.sh")
        .args(args)
        .current_dir(root)
        .output()?)
}

#[test]
fn every_listed_gate_step_has_a_handler() -> anyhow::Result<()> {
    let flavors: [(&[Component], Option<AuthProvider>); 3] = [
        (
            &[
                Component::Backend,
                Component::Web,
                Component::Mobile,
                Component::Mcp,
            ],
            Some(AuthProvider::Clerk),
        ),
        (
            &[Component::Backend, Component::Mobile],
            Some(AuthProvider::Oidc),
        ),
        (&[Component::Mobile], None),
    ];
    for (components, auth) in flavors {
        let parent = tempfile::tempdir()?;
        let root = generate_new(&strict_options(parent.path(), components, auth))?;
        let listing = gate(&root, &["--list-steps"])?;
        assert!(
            listing.status.success(),
            "{components:?} {auth:?}: {listing:?}"
        );
        let script = std::fs::read_to_string(root.join("scripts/quality-gate.sh"))?;
        let steps = String::from_utf8(listing.stdout)?;
        for name in steps
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            let handler = format!("\nstep_{}() {{", name.replace('-', "_"));
            assert!(
                script.contains(&handler),
                "{components:?} {auth:?}: step {name} has no handler"
            );
        }
        assert!(steps.lines().any(|line| line.starts_with("android-boot ")));
    }
    Ok(())
}

#[test]
fn local_steps_run_on_demand_and_unknown_steps_exit_with_usage_status() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&strict_options(parent.path(), &[Component::Mobile], None))?;
    std::fs::write(
        root.join("scripts/quality-gate.local.sh"),
        "step_extra_check() {\n  echo extra-check-ran\n}\n",
    )?;
    let listing = String::from_utf8(gate(&root, &["--list-steps"])?.stdout)?;
    assert!(!listing.lines().any(|line| line.starts_with("extra-check ")));
    let local = gate(&root, &["--step", "extra-check"])?;
    assert_eq!(local.status.code(), Some(0), "{local:?}");
    assert!(String::from_utf8(local.stdout)?.contains("extra-check-ran"));
    let unknown = gate(&root, &["--step", "no-such-step"])?;
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8(unknown.stderr)?.contains("gate: unknown step no-such-step"));
    Ok(())
}
