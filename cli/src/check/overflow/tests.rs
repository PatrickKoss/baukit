use std::{fs, path::Path};

use anyhow::Result;

use super::Overflow;
use crate::check::{CheckConfig, CheckContext, CheckOptions, Rule};

const ON: &str = "\n[profile.release]\noverflow-checks = true\n";

fn check(files: &[(&str, &str)]) -> Result<Vec<String>> {
    let root = tempfile::tempdir()?;
    for (path, text) in files {
        let file = root.path().join(path);
        fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
        fs::write(file, text)?;
    }
    let config = CheckConfig::load(root.path())?;
    let context = CheckContext {
        root: root.path(),
        config: &config,
        options: CheckOptions::default(),
    };
    Ok(Overflow
        .run(&context)?
        .iter()
        .map(ToString::to_string)
        .collect())
}

fn workspace(text: &str) -> String {
    format!("[workspace]\nmembers = [\"crates/*\"]\n{text}")
}

#[test]
fn a_workspace_that_stops_on_overflow_passes() -> Result<()> {
    let findings = check(&[
        ("backend/Cargo.toml", &workspace(ON)),
        (
            "backend/crates/shop/Cargo.toml",
            "[package]\nname = \"shop\"\n",
        ),
        (
            "scripts/tool/Cargo.toml",
            "[package]\nname = \"tool\"\nworkspace = \"../../backend\"\n",
        ),
    ])?;
    assert_eq!(findings, Vec::<String>::new());
    Ok(())
}

#[test]
fn every_workspace_root_needs_the_setting() -> Result<()> {
    let excluding = format!("[workspace]\nexclude = [\"fuzz\"]\n{ON}");
    let findings = check(&[
        ("backend/Cargo.toml", &excluding),
        (
            "backend/fuzz/Cargo.toml",
            "[package]\nname = \"shop-fuzz\"\n",
        ),
        ("other/Cargo.toml", &workspace("")),
        ("tool/Cargo.toml", "[package]\nname = \"tool\"\n"),
    ])?;
    assert_eq!(findings.len(), 3, "{findings:?}");
    for (finding, expected) in findings.iter().zip([
        "backend/fuzz/Cargo.toml: overflow-release: package `shop-fuzz`",
        "other/Cargo.toml: overflow-release: package `*`",
        "tool/Cargo.toml: overflow-release: package `tool`",
    ]) {
        assert!(finding.contains(expected), "{finding}");
    }
    Ok(())
}

#[test]
fn a_profile_that_turns_the_check_off_is_named_with_its_package_and_line() -> Result<()> {
    for (text, line, package) in [
        ("[profile.release]\noverflow-checks = false\n", 4, "*"),
        (
            "[profile.release.package.decoder]\noverflow-checks = false\n",
            7,
            "decoder",
        ),
        (
            "[profile.release.package.\"*\"]\nopt-level = 3\noverflow-checks = false\n",
            8,
            "*",
        ),
        (
            "[profile.release.build-override]\noverflow-checks = false\n",
            7,
            "*",
        ),
        (
            "[profile.fast]\ninherits = \"release\"\noverflow-checks = false\n",
            8,
            "*",
        ),
    ] {
        let on = if line == 4 { "" } else { ON };
        let findings = check(&[("Cargo.toml", &workspace(&format!("{on}{text}")))])?;
        let expected = format!("Cargo.toml:{line}: overflow-disabled: package `{package}`");
        assert_eq!(findings.len(), 1, "{text}: {findings:?}");
        assert!(findings[0].contains(&expected), "{text}: {findings:?}");
    }
    Ok(())
}

#[test]
fn cargo_configs_scripts_and_images_cannot_turn_the_check_off() -> Result<()> {
    for (path, text, line) in [
        (
            ".cargo/config.toml",
            "[profile.release]\noverflow-checks = false\n",
            2,
        ),
        (
            "backend/.cargo/config.toml",
            "[build]\nrustflags = [\"-C\", \"overflow-checks=off\"]\n",
            2,
        ),
        (
            ".cargo/config.toml",
            "[env]\nCARGO_PROFILE_RELEASE_OVERFLOW_CHECKS = { value = \"false\", force = true }\n",
            2,
        ),
        (
            "Dockerfile",
            "FROM rust\nENV CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=false\n",
            2,
        ),
        (
            ".github/workflows/ci.yml",
            "env:\n  CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS: \"false\"\n",
            2,
        ),
        (
            "scripts/build.sh",
            "RUSTFLAGS='-C overflow-checks=no' cargo build\n",
            1,
        ),
        (
            "Makefile",
            "build:\n\tcargo build --config profile.release.overflow-checks=false\n",
            2,
        ),
    ] {
        let findings = check(&[(path, text)])?;
        let expected = format!("{path}:{line}: overflow-disabled: package `*`");
        assert_eq!(findings.len(), 1, "{path}: {findings:?}");
        assert!(findings[0].contains(&expected), "{findings:?}");
    }
    let kept = check(&[
        (
            "build.sh",
            "# overflow-checks=off\ncargo build --config profile.release.overflow-checks=true\n",
        ),
        (
            "Dockerfile",
            "ENV CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true\n",
        ),
    ])?;
    assert_eq!(kept, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_waiver_accepts_one_package_and_needs_a_reason() -> Result<()> {
    let manifest = workspace(&format!(
        "{ON}[profile.release.package.decoder]\noverflow-checks = false\n[profile.release.package.resizer]\noverflow-checks = false\n"
    ));
    let waiver = "[[overflow.waivers]]\nrule = \"overflow-disabled\"\npackage = \"decoder\"\n";
    let accepted = check(&[
        ("Cargo.toml", &manifest),
        (
            "baukit-check.toml",
            &format!("{waiver}reason = \"wraps by the file format\"\n"),
        ),
    ])?;
    assert_eq!(accepted.len(), 1, "{accepted:?}");
    assert!(accepted[0].contains("package `resizer`"), "{accepted:?}");

    let unexplained = check(&[("Cargo.toml", &manifest), ("baukit-check.toml", waiver)])?;
    assert_eq!(unexplained.len(), 3, "{unexplained:?}");
    Ok(())
}
