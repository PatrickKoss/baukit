use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Result, ensure};
use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const IGNORE_FILES: [&str; 3] = [".gitignore", "mobile/.gitignore", "web/.gitignore"];
const COPIED_BY_THE_MUTATION_RUNS: [&str; 2] = [".mutants", "web/.stryker-tmp"];

fn ignored_dot_folders(root: &Path) -> Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    for file in IGNORE_FILES {
        let parent = Path::new(file).parent().unwrap_or(Path::new(""));
        for line in fs::read_to_string(root.join(file))?.lines() {
            let line = line.trim_start_matches('/');
            if let Some(folder) = line.strip_suffix('/').filter(|name| name.starts_with('.')) {
                folders.push(parent.join(folder));
            }
        }
    }
    Ok(folders)
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if name != ".git" {
                copy_tree(&entry.path(), &target.join(name))?;
            }
        } else {
            fs::copy(entry.path(), target.join(name))?;
        }
    }
    Ok(())
}

fn doctor_output(root: &Path) -> Result<(bool, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .arg("doctor")
        .current_dir(root)
        .output()?;
    let text = [output.stdout, output.stderr].concat();
    Ok((output.status.success(), String::from_utf8(text)?))
}

fn product(parent: &Path) -> Result<PathBuf> {
    product_with(
        parent,
        Components::from([Component::Backend, Component::Mobile, Component::Web]),
    )
}

fn product_with(parent: &Path, components: Components) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "copied-product".to_owned(),
        directory: parent.to_owned(),
        components,
        auth: Some(AuthProvider::Oidc),
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Strict,
        issued_on: None,
    })
}

fn git(root: &Path, arguments: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .status()?;
    ensure!(status.success(), "git {arguments:?}");
    Ok(())
}

#[test]
fn a_product_without_a_backend_ignores_what_its_gate_leaves_behind() -> Result<()> {
    for component in [Component::Web, Component::Mobile] {
        let parent = tempfile::tempdir()?;
        let root = product_with(parent.path(), Components::from([component]))?;
        git(&root, &["init", "--quiet"])?;
        for path in [
            ".env",
            ".quality-gate/gate.log",
            ".tools/bin/gitleaks",
            "scripts/__pycache__/gate.pyc",
        ] {
            git(&root, &["check-ignore", "--quiet", path])?;
        }
        ensure!(!fs::read_to_string(root.join(".gitignore"))?.contains("backend"));
    }
    Ok(())
}

#[test]
fn doctor_reads_a_committed_file_in_a_folder_named_like_a_work_folder() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    git(&root, &["init", "--quiet"])?;
    for folder in [".tools/helper", "mobile/.tools/helper", ".traces/x"] {
        let manifest = root.join(folder).join("package.json");
        fs::create_dir_all(root.join(folder))?;
        fs::write(
            &manifest,
            r#"{"dependencies":{"@baukit/async":"file:../async.tgz"}}"#,
        )?;
        let (passed, output) = doctor_output(&root)?;
        ensure!(passed, "{folder} holds no committed file:\n{output}");

        let path = format!("{folder}/package.json");
        git(&root, &["add", "--force", &path])?;
        let (passed, output) = doctor_output(&root)?;
        ensure!(!passed && output.contains(&path), "{folder}:\n{output}");

        git(&root, &["rm", "--quiet", "--force", &path])?;
    }
    Ok(())
}

#[test]
fn doctor_does_not_look_at_a_copy_of_the_product_in_an_ignored_dot_folder() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    let (passed, before) = doctor_output(&root)?;
    ensure!(passed, "{before}");

    let copy = parent.path().join("copy");
    copy_tree(&root, &copy)?;
    let folders = ignored_dot_folders(&root)?;
    for folder in COPIED_BY_THE_MUTATION_RUNS {
        ensure!(folders.contains(&PathBuf::from(folder)), "{folders:?}");
    }
    for folder in folders {
        copy_tree(&copy, &root.join(folder).join("tree"))?;
    }
    let (passed, after) = doctor_output(&root)?;
    ensure!(passed, "{after}");
    ensure!(
        before == after,
        "without copies:\n{before}\nwith copies:\n{after}"
    );
    Ok(())
}
