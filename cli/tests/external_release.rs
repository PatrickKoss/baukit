#![cfg(test)]
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    Component, Components, NewOptions, QualityProfile, doctor, generate_gitops, generate_new,
    read_manifest,
};

const RELEASE_SET: [&str; 15] = [
    "deploy/gitops/testing/release.yaml",
    "deploy/gitops/production/release.yaml",
    "deploy/cosign-signing-config.json",
    ".github/workflows/release.yml",
    ".github/workflows/promote.yml",
    "scripts/release.sh",
    "scripts/promote.sh",
    "scripts/check-release.sh",
    "scripts/baukit-commit.py",
    "scripts/image-signing.sh",
    "scripts/gitops-git.sh",
    "scripts/gitops-pins.py",
    "scripts/gitops-pins.test.py",
    "scripts/generate-provenance.py",
    "scripts/release-dry-run.test.py",
];
const RELEASE_TESTS: [&str; 2] = ["gitops-pins.test.py", "release-dry-run.test.py"];

const DIGEST_JOB: &str = "  release-digests:\n";

fn without_release_steps(ci: &str) -> Result<String> {
    for test in RELEASE_TESTS {
        ensure!(ci.contains(test), "{test} is not in ci.yml");
    }
    let (before, job) = ci
        .split_once(DIGEST_JOB)
        .context("ci.yml has no digest job")?;
    ensure!(job.contains("scripts/check-release.sh --between-releases\n"));
    let end = job.find("\n\n").context("no job follows")? + 2;
    Ok(format!("{before}{}", &job[end..])
        .split_inclusive('\n')
        .filter(|line| !RELEASE_TESTS.iter().any(|test| line.contains(test)))
        .collect())
}

fn options(directory: &Path, quality: QualityProfile) -> NewOptions {
    NewOptions {
        name: "lab-app".to_owned(),
        directory: directory.to_path_buf(),
        components: Components::from([Component::Backend]),
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality,
        issued_on: None,
    }
}

fn set_released_by(root: &Path, value: &str) -> Result<()> {
    let path = root.join("baukit.toml");
    let source = fs::read_to_string(&path)?;
    let edited = source.replace(
        "[gitops]\n",
        &format!("[gitops]\nreleased_by = \"{value}\"\n"),
    );
    ensure!(edited != source, "no [gitops] in\n{source}");
    Ok(fs::write(path, edited)?)
}

/// Renders the same product twice: with the default `[gitops]` and with `released_by = "external"`.
fn render_both(parent: &Path, quality: QualityProfile) -> Result<(PathBuf, PathBuf)> {
    let default = generate_new(&options(&parent.join("default"), quality))?;
    let external = parent.join("external");
    fs::create_dir_all(&external)?;
    fs::copy(default.join("baukit.toml"), external.join("baukit.toml"))?;
    set_released_by(&external, "external")?;
    let mut into_existing = options(&external, quality);
    into_existing.into_existing = true;
    Ok((default, generate_new(&into_existing)?))
}

fn files(root: &Path) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.insert(path.strip_prefix(root)?.to_string_lossy().into_owned());
            }
        }
    }
    Ok(found)
}

fn check_template_files(root: &Path, extra: &[&str]) -> Result<(bool, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "template-files"])
        .args(extra)
        .arg("--root")
        .arg(root)
        .output()?;
    Ok((output.status.success(), String::from_utf8(output.stdout)?))
}

#[test]
fn an_external_release_leaves_out_exactly_the_release_set() -> Result<()> {
    for quality in [QualityProfile::Standard, QualityProfile::Strict] {
        let parent = tempfile::tempdir()?;
        let (default, external) = render_both(parent.path(), quality)?;
        let (default_files, external_files) = (files(&default)?, files(&external)?);
        assert_eq!(external_files.difference(&default_files).count(), 0);
        for path in RELEASE_SET {
            ensure!(default_files.contains(path), "{path} not in the default");
            ensure!(!external_files.contains(path), "{path} rendered");
        }
        for path in default_files.difference(&external_files) {
            ensure!(
                path.starts_with("deploy/gitops/")
                    || path == "scripts/generate-vex.py"
                    || RELEASE_SET.contains(&path.as_str()),
                "{path} is not part of the release set"
            );
        }
        ensure!(external_files.contains("scripts/docker.sh"));

        let ci = |root: &Path| fs::read_to_string(root.join(".github/workflows/ci.yml"));
        let default_ci = ci(&default)?;
        assert_eq!(ci(&external)?, without_release_steps(&default_ci)?);
    }
    Ok(())
}

#[test]
fn the_strict_gate_tells_deploy_values_about_the_external_release() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (default, external) = render_both(parent.path(), QualityProfile::Strict)?;
    let gate = |root: &Path| fs::read_to_string(root.join("scripts/quality-gate.sh"));
    ensure!(!gate(&default)?.contains("--external-release"));
    ensure!(gate(&external)?.contains("    --external-release . \"$baukit_root/deploy/chart"));
    Ok(())
}

#[test]
fn template_files_needs_every_owned_file_but_the_release_set() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), QualityProfile::Standard))?;
    for path in files(&root)? {
        if RELEASE_SET.contains(&path.as_str()) || path == "scripts/generate-vex.py" {
            fs::remove_file(root.join(path))?;
        }
    }
    let (passed, output) = check_template_files(&root, &["--update"])?;
    ensure!(!passed, "the release set is required by default\n{output}");
    ensure!(
        output.contains("scripts/release-dry-run.test.py"),
        "{output}"
    );

    set_released_by(&root, "external")?;
    let ci = root.join(".github/workflows/ci.yml");
    fs::write(&ci, without_release_steps(&fs::read_to_string(&ci)?)?)?;
    let (passed, output) = check_template_files(&root, &["--update"])?;
    ensure!(passed, "{output}");
    assert_eq!(
        check_template_files(&root, &[])?,
        (true, "template-files: ok\n".to_owned())
    );

    fs::remove_file(root.join("scripts/docker.sh"))?;
    let (passed, output) = check_template_files(&root, &[])?;
    ensure!(!passed, "{output}");
    assert_eq!(
        output,
        "template-files: scripts/docker.sh: template-owned file is missing; restore it from the template\ntemplate-files: 1 finding\n"
    );
    Ok(())
}

#[test]
fn doctor_reports_the_same_for_both_release_owners() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (default, external) = render_both(parent.path(), QualityProfile::Strict)?;
    let report = |root: &Path| {
        doctor(root)
            .err()
            .map(|error| error.to_string().replace(&root.display().to_string(), ""))
    };
    assert_eq!(report(&external), report(&default));
    Ok(())
}

#[test]
fn generate_gitops_refuses_an_externally_released_product() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (_, external) = render_both(parent.path(), QualityProfile::Standard)?;
    let before = files(&external)?;
    let error = generate_gitops(&external)
        .err()
        .context("another repository releases the product")?;
    ensure!(
        error.to_string().contains("released_by = \"external\""),
        "{error}"
    );
    assert_eq!(files(&external)?, before);
    Ok(())
}

#[test]
fn released_by_takes_only_known_values() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), QualityProfile::Standard))?;
    set_released_by(&root, "platform-infra")?;
    let error = format!(
        "{:#}",
        read_manifest(&root)
            .err()
            .context("an unknown value must fail")?
    );
    ensure!(
        error.contains("unknown variant `platform-infra`"),
        "{error}"
    );
    Ok(())
}
