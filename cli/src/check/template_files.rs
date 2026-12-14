use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{CheckContext, Finding, Rule};
use crate::{
    SKILL_ROOTS, TEMPLATE_VERSION,
    generate::{render_template_owned, render_template_owned_at},
    manifest::read_manifest,
};

mod pins;

const NAME: &str = "template-files";
/// Written by `baukit new`, rewritten by `baukit check template-files --update`.
pub const MANIFEST_PATH: &str = ".baukit/template-files.toml";
const MANIFEST_HEADER: &str = "\
# Files the baukit template owns, with the SHA-256 of their rendered content.
# `baukit check template-files` fails when one of them changes. Put product additions in
# scripts/quality-gate.local.sh instead of editing these files. After re-rendering the
# template for a baukit upgrade, run `baukit check template-files --update`.
";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    files: BTreeMap<String, String>,
}

/// Lower-case hex SHA-256 of `contents`.
pub fn sha256_hex(contents: &[u8]) -> String {
    Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Renders the manifest for `files`, a map from product-relative path to file content hash.
///
/// # Errors
///
/// Returns an error when the map cannot be serialized as TOML.
pub fn render_manifest(files: BTreeMap<String, String>) -> Result<String> {
    let body = toml::to_string(&Manifest { files })?;
    Ok(format!("{MANIFEST_HEADER}\n{body}"))
}

pub struct TemplateFiles;

impl Rule for TemplateFiles {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let manifest_path = context.root.join(MANIFEST_PATH);
        let source = match fs::read_to_string(&manifest_path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(vec![Finding::note(
                    NAME,
                    MANIFEST_PATH,
                    "not configured; `baukit new` writes this manifest for generated products",
                )]);
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to read {}", manifest_path.display()));
            }
        };
        let manifest: Manifest = toml::from_str(&source)
            .with_context(|| format!("invalid {}", manifest_path.display()))?;
        let owned = render_template_owned(context.root)?;
        let rendered =
            (read_manifest(context.root)?.template_version == TEMPLATE_VERSION).then_some(&owned);
        let mut findings = if context.options.update {
            update(context.root, &manifest, &owned, rendered)?
        } else {
            check(context.root, &manifest, rendered)?
        };
        findings.extend(version_pins(context.root, &manifest, &owned)?);
        Ok(findings)
    }
}

/// A template version no release carries. Rendering the owned files with it as well shows which
/// lines depend on the template version: only those are pins.
const PROBE_VERSION: &str = "0.0.0-pin-probe";

/// Template-rendered version pins must carry the product's `template_version`. The CLI renders the
/// owned files at its own version, so the check runs only when that matches the product; doctor
/// reports a mismatch.
fn version_pins(
    root: &Path,
    manifest: &Manifest,
    owned: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<Finding>> {
    let expected = read_manifest(root)?.template_version;
    if expected != TEMPLATE_VERSION {
        return Ok(vec![Finding::note(
            NAME,
            "baukit.toml",
            format!(
                "template_version {expected} differs from CLI {TEMPLATE_VERSION}; version pins and rendered files not checked"
            ),
        )]);
    }
    let probe = render_template_owned_at(root, PROBE_VERSION)?;
    pins::stale_pins(
        root,
        manifest.files.keys(),
        &pins::Renders {
            current: owned,
            probe: &probe,
            version: TEMPLATE_VERSION,
        },
        &expected,
    )
}

fn current_hash(root: &Path, path: &str) -> Result<Option<String>> {
    match fs::read(root.join(path)) {
        Ok(contents) => Ok(Some(sha256_hex(&contents))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to read {path}")),
    }
}

const MISSING: &str = "template-owned file is missing; restore it from the template";

/// Where a product puts its change instead of the owned file at `path`.
fn home_of_changes(path: &str) -> &'static str {
    if SKILL_ROOTS
        .iter()
        .any(|root| Path::new(path).starts_with(root))
    {
        "a skill of your own with another name"
    } else {
        "scripts/quality-gate.local.sh"
    }
}

fn changed(path: &str) -> String {
    let home = home_of_changes(path);
    format!(
        "template-owned file differs from the template; move the change into {home} and restore the file"
    )
}

fn stale(path: &str) -> String {
    let home = home_of_changes(path);
    format!(
        "template-owned file differs from the template render; restore it from the template and move product changes into {home}"
    )
}

/// Compares the product's files with the recorded hashes and, when `rendered` holds the owned files
/// rendered at the product's template version, with that render. A rendered file must exist, and a
/// tracked one must match the render. A rendered file the manifest does not track is product-owned
/// (`--update` leaves forks untracked), so only its absence is an error.
fn check(
    root: &Path,
    manifest: &Manifest,
    rendered: Option<&BTreeMap<String, Vec<u8>>>,
) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    let mut reported = BTreeSet::new();
    for (path, expected) in &manifest.files {
        let message = match current_hash(root, path)? {
            None => MISSING.to_owned(),
            Some(actual) if &actual != expected => changed(path),
            Some(_) => continue,
        };
        reported.insert(path.as_str());
        findings.push(Finding::error(NAME, path.as_str(), message));
    }
    for (path, contents) in rendered.into_iter().flatten() {
        if reported.contains(path.as_str()) {
            continue;
        }
        let message = match current_hash(root, path)? {
            None => MISSING.to_owned(),
            Some(actual) if manifest.files.contains_key(path) && actual != sha256_hex(contents) => {
                stale(path)
            }
            Some(_) => continue,
        };
        findings.push(Finding::error(NAME, path.as_str(), message));
    }
    findings.sort_by_key(ToString::to_string);
    Ok(findings)
}

/// Rewrites every hash from the current file, drops entries whose file is gone, and adds the
/// `owned` files the manifest lacks when the product holds them unchanged. With `rendered`, a
/// tracked file must match the render and a rendered file must exist: `--update` keeps the old
/// row and reports an error instead of recording a stale or missing file.
fn update(
    root: &Path,
    manifest: &Manifest,
    owned: &BTreeMap<String, Vec<u8>>,
    rendered: Option<&BTreeMap<String, Vec<u8>>>,
) -> Result<Vec<Finding>> {
    let mut files = BTreeMap::new();
    let mut findings = Vec::new();
    for (path, recorded) in &manifest.files {
        let render = rendered.and_then(|rendered| rendered.get(path));
        match (current_hash(root, path)?, render) {
            (None, None) => {}
            (None, Some(_)) => {
                files.insert(path.clone(), recorded.clone());
                findings.push(Finding::error(NAME, path.as_str(), MISSING));
            }
            (Some(actual), Some(contents)) if actual != sha256_hex(contents) => {
                files.insert(path.clone(), recorded.clone());
                findings.push(Finding::error(
                    NAME,
                    path.as_str(),
                    format!(
                        "{}; --update records only the rendered content",
                        stale(path)
                    ),
                ));
            }
            (Some(actual), _) => {
                files.insert(path.clone(), actual);
            }
        }
    }
    for (path, contents) in owned
        .iter()
        .filter(|(path, _)| !manifest.files.contains_key(*path))
    {
        let Some(actual) = current_hash(root, path)? else {
            if rendered.is_some() {
                findings.push(Finding::error(NAME, path.as_str(), MISSING));
            }
            continue;
        };
        if actual == sha256_hex(contents) {
            files.insert(path.clone(), actual);
        } else {
            findings.push(Finding::note(
                NAME,
                path.as_str(),
                "template-owned but diverged, not tracked",
            ));
        }
    }
    for test in tests_of_product_scripts(root, &files) {
        files.remove(&test);
        findings.push(Finding::note(
            NAME,
            test.as_str(),
            "tests a product-owned script, not tracked",
        ));
    }
    let target = root.join(MANIFEST_PATH);
    fs::write(&target, render_manifest(files)?)
        .with_context(|| format!("failed to write {}", target.display()))?;
    Ok(findings)
}

/// A script's test follows the script: once the product owns `scripts/<name>.py`, a template
/// change to `scripts/tests/test_<name>.py` would test code the product no longer has.
fn tests_of_product_scripts(root: &Path, files: &BTreeMap<String, String>) -> Vec<String> {
    files
        .keys()
        .filter(|test| {
            script_under_test(test)
                .is_some_and(|script| !files.contains_key(&script) && root.join(&script).is_file())
        })
        .cloned()
        .collect()
}

fn script_under_test(test: &str) -> Option<String> {
    let name = test
        .strip_prefix("scripts/tests/test_")?
        .strip_suffix(".py")?;
    Some(format!("scripts/{name}.py"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_product(root: &Path) -> Result<()> {
        fs::create_dir_all(root.join("scripts"))?;
        fs::create_dir_all(root.join(".baukit"))?;
        fs::write(root.join("scripts/gate.sh"), "echo gate\n")?;
        fs::write(root.join("scripts/openapi.sh"), "echo openapi\n")?;
        let files = BTreeMap::from([
            ("scripts/gate.sh".to_owned(), sha256_hex(b"echo gate\n")),
            (
                "scripts/openapi.sh".to_owned(),
                sha256_hex(b"echo openapi\n"),
            ),
        ]);
        fs::write(root.join(MANIFEST_PATH), render_manifest(files)?)?;
        Ok(())
    }

    fn manifest(root: &Path) -> Result<Manifest> {
        Ok(toml::from_str(&fs::read_to_string(
            root.join(MANIFEST_PATH),
        )?)?)
    }

    fn messages(root: &Path) -> Result<Vec<String>> {
        Ok(check(root, &manifest(root)?, None)?
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    #[test]
    fn unchanged_files_pass() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        assert!(messages(root.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn edited_and_missing_files_are_named() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate.sh"), "echo forked\n")?;
        fs::remove_file(root.path().join("scripts/openapi.sh"))?;
        assert_eq!(
            messages(root.path())?,
            vec![
                "template-files: scripts/gate.sh: template-owned file differs from the template; move the change into scripts/quality-gate.local.sh and restore the file",
                "template-files: scripts/openapi.sh: template-owned file is missing; restore it from the template",
            ]
        );
        Ok(())
    }

    #[test]
    fn an_edited_skill_is_sent_to_a_skill_of_the_product() {
        for path in [
            ".claude/skills/baukit-upgrade/SKILL.md",
            ".agents/skills/qa/references/native-mobile.md",
        ] {
            for message in [changed(path), stale(path)] {
                assert!(
                    message.contains("a skill of your own with another name"),
                    "{message}"
                );
            }
        }
    }

    fn owned(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(path, contents)| ((*path).to_owned(), contents.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn update_rewrites_hashes_and_drops_removed_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate.sh"), "echo upgraded\n")?;
        fs::remove_file(root.path().join("scripts/openapi.sh"))?;
        let findings = update(root.path(), &manifest(root.path())?, &BTreeMap::new(), None)?;
        assert!(findings.is_empty());
        assert!(messages(root.path())?.is_empty());
        assert_eq!(
            manifest(root.path())?.files.keys().collect::<Vec<_>>(),
            vec!["scripts/gate.sh"]
        );
        Ok(())
    }

    #[test]
    fn update_adds_identical_new_template_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate_locks.py"), "locks\n")?;
        let owned = owned(&[("scripts/gate_locks.py", "locks\n")]);
        let findings = update(root.path(), &manifest(root.path())?, &owned, None)?;
        assert!(findings.is_empty());
        assert_eq!(
            manifest(root.path())?.files.get("scripts/gate_locks.py"),
            Some(&sha256_hex(b"locks\n"))
        );
        Ok(())
    }

    #[test]
    fn update_reports_diverged_new_template_files_without_tracking_them() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate_locks.py"), "forked\n")?;
        let owned = owned(&[("scripts/gate_locks.py", "locks\n")]);
        let findings = update(root.path(), &manifest(root.path())?, &owned, None)?;
        assert_eq!(
            findings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec![
                "template-files: scripts/gate_locks.py: note: template-owned but diverged, not tracked"
            ]
        );
        assert!(
            !manifest(root.path())?
                .files
                .contains_key("scripts/gate_locks.py")
        );
        Ok(())
    }

    #[test]
    fn update_untracks_the_test_of_a_product_owned_script() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::create_dir_all(root.path().join("scripts/tests"))?;
        fs::write(root.path().join("scripts/keycloak_policy.py"), "forked\n")?;
        fs::write(
            root.path().join("scripts/tests/test_keycloak_policy.py"),
            "test\n",
        )?;
        fs::write(root.path().join("scripts/tests/test_gate.py"), "test\n")?;
        let owned = owned(&[
            ("scripts/keycloak_policy.py", "policy\n"),
            ("scripts/tests/test_keycloak_policy.py", "test\n"),
            ("scripts/tests/test_gate.py", "test\n"),
        ]);
        let findings = update(root.path(), &manifest(root.path())?, &owned, None)?;
        assert_eq!(
            findings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec![
                "template-files: scripts/keycloak_policy.py: note: template-owned but diverged, not tracked",
                "template-files: scripts/tests/test_keycloak_policy.py: note: tests a product-owned script, not tracked",
            ]
        );
        let tracked = manifest(root.path())?.files;
        assert!(!tracked.contains_key("scripts/tests/test_keycloak_policy.py"));
        assert!(tracked.contains_key("scripts/tests/test_gate.py"));
        Ok(())
    }

    #[test]
    fn update_ignores_new_template_files_the_product_lacks() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        let owned = owned(&[("scripts/gate_locks.py", "locks\n")]);
        let findings = update(root.path(), &manifest(root.path())?, &owned, None)?;
        assert!(findings.is_empty());
        assert!(
            !manifest(root.path())?
                .files
                .contains_key("scripts/gate_locks.py")
        );
        Ok(())
    }

    #[test]
    fn update_keeps_tracked_rows_out_of_the_divergence_report() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate.sh"), "echo upgraded\n")?;
        let owned = owned(&[("scripts/gate.sh", "echo template\n")]);
        let findings = update(root.path(), &manifest(root.path())?, &owned, None)?;
        assert!(findings.is_empty());
        assert_eq!(
            manifest(root.path())?.files.get("scripts/gate.sh"),
            Some(&sha256_hex(b"echo upgraded\n"))
        );
        Ok(())
    }

    fn rendered_messages(root: &Path, rendered: &BTreeMap<String, Vec<u8>>) -> Result<Vec<String>> {
        Ok(check(root, &manifest(root)?, Some(rendered))?
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    #[test]
    fn check_reports_a_rendered_file_the_product_never_copied() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        let rendered = owned(&[
            ("scripts/gate.sh", "echo gate\n"),
            ("scripts/openapi.sh", "echo openapi\n"),
            ("scripts/gate_locks.py", "locks\n"),
        ]);
        assert_eq!(
            rendered_messages(root.path(), &rendered)?,
            vec![
                "template-files: scripts/gate_locks.py: template-owned file is missing; restore it from the template"
            ]
        );
        fs::write(root.path().join("scripts/gate_locks.py"), "locks\n")?;
        assert!(rendered_messages(root.path(), &rendered)?.is_empty());
        Ok(())
    }

    #[test]
    fn check_reports_a_tracked_file_whose_hash_was_blessed_but_differs_from_the_render()
    -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        let rendered = owned(&[
            ("scripts/gate.sh", "echo gate v2\n"),
            ("scripts/openapi.sh", "echo openapi\n"),
        ]);
        assert!(messages(root.path())?.is_empty());
        assert_eq!(
            rendered_messages(root.path(), &rendered)?,
            vec![format!(
                "template-files: scripts/gate.sh: {}",
                stale("scripts/gate.sh")
            )]
        );
        Ok(())
    }

    #[test]
    fn check_leaves_hook_files_and_untracked_forks_to_the_product() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(
            root.path().join("scripts/quality-gate.local.sh"),
            "local_steps() { :; }\n",
        )?;
        fs::write(root.path().join("scripts/keycloak_policy.py"), "forked\n")?;
        let rendered = owned(&[
            ("scripts/gate.sh", "echo gate\n"),
            ("scripts/openapi.sh", "echo openapi\n"),
            ("scripts/keycloak_policy.py", "policy\n"),
        ]);
        assert!(rendered_messages(root.path(), &rendered)?.is_empty());
        Ok(())
    }

    #[test]
    fn update_refuses_to_record_a_file_that_differs_from_the_render() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::write(root.path().join("scripts/gate.sh"), "echo forked\n")?;
        let rendered = owned(&[
            ("scripts/gate.sh", "echo gate\n"),
            ("scripts/openapi.sh", "echo openapi\n"),
        ]);
        let findings = update(
            root.path(),
            &manifest(root.path())?,
            &rendered,
            Some(&rendered),
        )?;
        assert_eq!(
            findings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec![format!(
                "template-files: scripts/gate.sh: {}; --update records only the rendered content",
                stale("scripts/gate.sh")
            )]
        );
        assert_eq!(
            manifest(root.path())?.files.get("scripts/gate.sh"),
            Some(&sha256_hex(b"echo gate\n"))
        );
        Ok(())
    }

    #[test]
    fn update_reports_missing_rendered_files_and_keeps_their_rows() -> Result<()> {
        let root = tempfile::tempdir()?;
        write_product(root.path())?;
        fs::remove_file(root.path().join("scripts/openapi.sh"))?;
        let rendered = owned(&[
            ("scripts/gate.sh", "echo gate\n"),
            ("scripts/openapi.sh", "echo openapi\n"),
            ("scripts/gate_locks.py", "locks\n"),
        ]);
        let findings = update(
            root.path(),
            &manifest(root.path())?,
            &rendered,
            Some(&rendered),
        )?;
        assert_eq!(
            findings.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec![
                "template-files: scripts/openapi.sh: template-owned file is missing; restore it from the template",
                "template-files: scripts/gate_locks.py: template-owned file is missing; restore it from the template",
            ]
        );
        assert!(
            manifest(root.path())?
                .files
                .contains_key("scripts/openapi.sh")
        );
        Ok(())
    }

    #[test]
    fn update_restores_rows_dropped_from_a_generated_product() -> Result<()> {
        use crate::{Component, Components, NewOptions, QualityProfile, generate_new};

        let parent = tempfile::tempdir()?;
        let root = generate_new(&NewOptions {
            name: "rows-product".to_owned(),
            directory: parent.path().to_owned(),
            components: Components::from([Component::Backend]),
            auth: None,
            force: false,
            into_existing: false,
            resolve_lockfiles: false,
            baukit_path: None,
            port_offset: 0,
            quality: QualityProfile::Strict,
            issued_on: None,
        })?;
        let full = manifest(&root)?;
        let mut trimmed = full.files.clone();
        assert!(trimmed.remove("scripts/gate_locks.py").is_some());
        fs::write(root.join(MANIFEST_PATH), render_manifest(trimmed)?)?;
        let owned = render_template_owned(&root)?;
        let findings = update(&root, &manifest(&root)?, &owned, Some(&owned))?;
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(manifest(&root)?.files, full.files);
        Ok(())
    }
}
