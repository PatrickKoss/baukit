#![cfg(test)]
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use baukit_cli::generate_new;

use crate::snapshot_flavors::snapshot_flavors;

const INVENTORY: &str = "data-inventory.toml";

const REPORT: &str = r#"
[purposes.diagnostics]
description = "Find errors."
store = "diagnostics"

[reports.client-errors]
purpose = "diagnostics"
description = "Error reports."
data = ["crash", "diagnostics"]
linked = false
optional = false
retention = "14 days"
legal_basis = "Art. 6(1)(f) GDPR"
"#;

fn product(parent: &Path, flavor: &str) -> anyhow::Result<PathBuf> {
    let options = snapshot_flavors(parent)
        .find(|(name, _)| *name == flavor)
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("no flavor {flavor}"))?;
    generate_new(&options)
}

struct Run {
    code: Option<i32>,
    text: String,
}

fn baukit(root: &Path, arguments: &[&str]) -> anyhow::Result<Run> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(arguments)
        .arg("--root")
        .arg(root)
        .output()?;
    Ok(Run {
        code: output.status.code(),
        text: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    })
}

fn check(root: &Path) -> anyhow::Result<Run> {
    baukit(root, &["check", "data-inventory"])
}

fn edit(path: &Path, from: &str, to: &str) -> anyhow::Result<()> {
    let text = fs::read_to_string(path)?;
    assert!(text.contains(from), "{} lacks {from}", path.display());
    fs::write(path, text.replace(from, to))?;
    Ok(())
}

/// The inventory without its `[reports]` entries.
fn drop_reports(root: &Path) -> anyhow::Result<()> {
    let path = root.join(INVENTORY);
    let mut inventory: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
    assert!(inventory.remove("reports").is_some(), "no [reports]");
    fs::write(&path, toml::to_string(&inventory)?)?;
    Ok(())
}

#[test]
fn a_fresh_app_passes_and_shows_the_open_decision_until_it_is_live() -> anyhow::Result<()> {
    for flavor in ["web", "mobile", "combined"] {
        let parent = tempfile::tempdir()?;
        let root = product(parent.path(), flavor)?;
        let run = check(&root)?;
        assert_eq!(run.code, Some(0), "{flavor}: {}", run.text);
        assert!(
            run.text
                .contains("[reports.client-errors] linked is undecided"),
            "{flavor}: {}",
            run.text
        );

        let manifest = root.join("baukit.toml");
        let text = fs::read_to_string(&manifest)?;
        fs::write(&manifest, format!("{text}\n[release]\nlive = true\n"))?;
        let live = check(&root)?;
        assert_eq!(live.code, Some(1), "{flavor}: {}", live.text);
        assert!(
            live.text
                .contains("[reports.client-errors] linked is undecided"),
            "{flavor}: {}",
            live.text
        );
    }
    Ok(())
}

#[test]
fn a_decided_report_leaves_no_finding() -> anyhow::Result<()> {
    for answer in ["true", "false"] {
        let parent = tempfile::tempdir()?;
        let root = product(parent.path(), "web")?;
        edit(
            &root.join(INVENTORY),
            "linked = \"undecided\"",
            &format!("linked = {answer}"),
        )?;
        let run = check(&root)?;
        assert_eq!(run.code, Some(0), "{}", run.text);
        assert!(!run.text.contains("[reports"), "{}", run.text);
    }
    Ok(())
}

#[test]
fn an_app_with_the_telemetry_client_needs_a_report() -> anyhow::Result<()> {
    for (flavor, source) in [
        ("web", "web/src/telemetry.ts"),
        ("mobile", "mobile/src/telemetry.ts"),
    ] {
        let parent = tempfile::tempdir()?;
        let root = product(parent.path(), flavor)?;
        drop_reports(&root)?;
        baukit(&root, &["compliance", "render"])?;
        let run = check(&root)?;
        assert_eq!(run.code, Some(1), "{flavor}: {}", run.text);
        assert!(
            run.text.contains(&format!(
                "{source} sends error reports through the baukit telemetry client"
            )),
            "{flavor}: {}",
            run.text
        );
    }
    Ok(())
}

#[test]
fn an_app_with_the_telemetry_client_needs_an_inventory() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), "web")?;
    fs::remove_file(root.join(INVENTORY))?;
    let run = check(&root)?;
    assert_eq!(run.code, Some(1), "{}", run.text);
    assert!(run.text.contains("web/src/telemetry.ts"), "{}", run.text);
    Ok(())
}

#[test]
fn a_product_without_client_telemetry_needs_no_report() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let backend = product(parent.path(), "backend")?;
    assert!(!fs::read_to_string(backend.join(INVENTORY))?.contains("[reports"));
    let run = check(&backend)?;
    assert_eq!(run.code, Some(0), "{}", run.text);
    assert!(!run.text.contains("report"), "{}", run.text);

    let parent = tempfile::tempdir()?;
    let web = product(parent.path(), "web")?;
    drop_reports(&web)?;
    fs::write(
        web.join("web/src/telemetry.ts"),
        "export { AppErrorBoundary } from '@baukit/telemetry-web';\n",
    )?;
    let run = check(&web)?;
    assert_eq!(run.code, Some(0), "{}", run.text);
    assert!(!run.text.contains("telemetry client"), "{}", run.text);
    Ok(())
}

#[test]
fn an_unknown_report_value_is_an_error_that_names_the_allowed_ones() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), "web")?;
    edit(
        &root.join(INVENTORY),
        "data = [\"crash\", \"diagnostics\"]",
        "data = [\"screenshots\"]",
    )?;
    for run in [check(&root)?, baukit(&root, &["compliance", "render"])?] {
        assert_ne!(run.code, Some(0), "{}", run.text);
        assert!(
            run.text.contains("expected `crash` or `diagnostics`"),
            "{}",
            run.text
        );
    }
    Ok(())
}

#[test]
fn a_report_changes_only_the_store_answers_and_the_record() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), "backend")?;
    let render = |out: &str| -> anyhow::Result<PathBuf> {
        let directory = parent.path().join(out);
        let run = baukit(
            &root,
            &[
                "compliance",
                "render",
                "--out",
                directory.to_str().unwrap_or_default(),
            ],
        )?;
        assert_eq!(run.code, Some(0), "{}", run.text);
        Ok(directory)
    };
    let before = render("before")?;
    let path = root.join(INVENTORY);
    let text = fs::read_to_string(&path)?;
    fs::write(&path, format!("{text}{REPORT}"))?;
    let after = render("after")?;

    let mut changed = Vec::new();
    for entry in fs::read_dir(&before)? {
        let name = entry?.file_name();
        if fs::read(before.join(&name))? != fs::read(after.join(&name))? {
            changed.push(name.to_string_lossy().into_owned());
        }
    }
    changed.sort();
    assert_eq!(
        changed,
        [
            "PrivacyInfo.xcprivacy",
            "play-data-safety.md",
            "record-of-processing.md"
        ]
    );
    let manifest = fs::read_to_string(after.join("PrivacyInfo.xcprivacy"))?;
    assert!(
        manifest.contains("<string>NSPrivacyCollectedDataTypeCrashData</string>"),
        "{manifest}"
    );
    Ok(())
}
