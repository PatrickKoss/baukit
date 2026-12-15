#![cfg(all(test, unix))]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const CLIENTS: [Component; 2] = [Component::Web, Component::Mobile];
const EVERYTHING: [Component; 5] = [
    Component::Backend,
    Component::Web,
    Component::Mobile,
    Component::Worker,
    Component::Platform,
];

fn strict_product(
    parent: &Path,
    name: &str,
    components: &[Component],
    auth: Option<AuthProvider>,
) -> anyhow::Result<PathBuf> {
    let root = generate_new(&NewOptions {
        name: name.to_owned(),
        directory: parent.to_path_buf(),
        components: components.iter().copied().collect::<Components>(),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })?;
    git(&root, &["init", "--quiet"])?;
    git(&root, &["add", "--all"])?;
    Ok(root)
}

fn git(root: &Path, arguments: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .status()?;
    anyhow::ensure!(status.success(), "git {arguments:?} failed");
    Ok(())
}

fn gate_step(root: &Path, arguments: [&str; 2]) -> anyhow::Result<Output> {
    Ok(Command::new("sh")
        .arg("scripts/quality-gate.sh")
        .args(arguments)
        .env_remove("BAUKIT_GATE_COUNTS")
        .env_remove("BAUKIT_GATE_LOG_DIR")
        .current_dir(root)
        .output()?)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn script_tests_of_a_generated_product_pass_in_its_gate_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(
        parent.path(),
        "script-tests",
        &EVERYTHING,
        Some(AuthProvider::Oidc),
    )?;
    let output = gate_step(&root, ["--step", "scripts-tests"])?;
    assert!(output.status.success(), "{}", text(&output));
    Ok(())
}

#[test]
fn every_test_file_of_a_generated_product_runs_in_a_gate_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let products: [(&str, &[Component], Option<AuthProvider>); 10] = [
        ("backend", &[Component::Backend], None),
        ("web", &[Component::Web], None),
        ("mobile", &[Component::Mobile], None),
        ("clients", &CLIENTS, None),
        ("combined", &EVERYTHING, None),
        ("oidc", &EVERYTHING, Some(AuthProvider::Oidc)),
        ("clerk", &EVERYTHING, Some(AuthProvider::Clerk)),
        ("workos", &EVERYTHING, Some(AuthProvider::Workos)),
        ("web-oidc", &[Component::Web], Some(AuthProvider::Oidc)),
        ("web-clerk", &[Component::Web], Some(AuthProvider::Clerk)),
    ];
    for (name, components, auth) in products {
        let root = strict_product(parent.path(), name, components, auth)?;
        let output = gate_step(&root, ["--step", "test-inventory"])?;
        assert!(output.status.success(), "{name}:\n{}", text(&output));
    }
    Ok(())
}

#[test]
fn the_template_browser_specs_run_on_every_playwright_project() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(
        parent.path(),
        "specs",
        &EVERYTHING,
        Some(AuthProvider::Oidc),
    )?;
    let output = gate_step(&root, ["--step", "spec-purposes"])?;
    assert!(output.status.success(), "{}", text(&output));
    Ok(())
}

#[test]
fn a_test_file_that_no_gate_step_runs_fails_the_product_gate() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(parent.path(), "orphans", &EVERYTHING, None)?;
    let orphans = [
        ("backend/tests/unlisted/deep.rs", "#[test]\nfn works() {}\n"),
        ("web/lib/a.test.ts", ""),
        ("web/scripts/a.test.mjs", ""),
        ("mobile/lib/a.test.tsx", ""),
        ("scripts/a.test.py", ""),
        ("scripts/a.browser.mjs", ""),
        ("deploy/rules.test.yml", ""),
    ];
    for (path, content) in orphans {
        let file = root.join(path);
        if let Some(directory) = file.parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(file, content)?;
    }
    git(&root, &["add", "--all"])?;
    let output = gate_step(&root, ["--step", "test-inventory"])?;
    assert!(!output.status.success());
    let report = text(&output);
    for (path, _) in orphans {
        assert!(
            report.contains(&format!("orphan {path}:")),
            "{path}:\n{report}"
        );
    }
    Ok(())
}

#[test]
fn a_product_without_a_web_app_counts_the_playwright_tests_of_its_own_step() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = strict_product(parent.path(), "reader", &[Component::Mobile], None)?;
    fs::write(
        root.join("scripts/quality-gate.local.sh"),
        r#"step_reader_browsers() {
  use_playwright_report reader-browsers
  echo '{"stats":{"expected":7,"unexpected":0,"flaky":0,"skipped":0}}' >"$PLAYWRIGHT_JSON_OUTPUT_FILE"
  count playwright "$playwright_report"
}
"#,
    )?;
    let output = gate_step(&root, ["--step", "reader-browsers"])?;
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("checked 7"), "{}", text(&output));
    Ok(())
}
