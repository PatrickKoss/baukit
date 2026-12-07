use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::doctor_layout;

const FUZZ_LOCKFILE: &str = "backend/fuzz/Cargo.lock";

struct Pin {
    name: String,
    version: String,
    kind: PinKind,
}

enum PinKind {
    Requirement,
    Resolution,
    PnpmResolution,
}

impl Pin {
    fn new(name: &str, version: &str, kind: PinKind) -> Self {
        Self {
            name: name.to_owned(),
            version: version.to_owned(),
            kind,
        }
    }

    fn matches(&self, expected: &str) -> bool {
        match self.kind {
            PinKind::Requirement => {
                self.version.strip_prefix('=').unwrap_or(&self.version) == expected
            }
            PinKind::Resolution => self.version == expected,
            PinKind::PnpmResolution => self.version.split('(').next() == Some(expected),
        }
    }
}

pub(super) fn validate_registry_pins(
    root: &Path,
    expected: &str,
    successes: &mut Vec<String>,
    failures: &mut Vec<String>,
) -> Result<()> {
    let initial = failures.len();
    let mut checked = 0;
    for extension in ["toml", "lock", "json", "yaml"] {
        let listed = doctor_layout::files(root, extension)?;
        for path in doctor_layout::product_files(root, extension)? {
            let fuzz_copy = path
                .strip_prefix(root)
                .is_ok_and(|relative| relative == Path::new(FUZZ_LOCKFILE));
            if fuzz_copy && !listed.contains(&path) {
                continue;
            }
            let filename = path.file_name().and_then(|name| name.to_str());
            if !matches!(
                filename,
                Some(
                    "Cargo.toml"
                        | "Cargo.lock"
                        | "package.json"
                        | "pnpm-lock.yaml"
                        | "pnpm-workspace.yaml"
                )
            ) {
                continue;
            }
            let relative = path.strip_prefix(root)?;
            if doctor_layout::is_fixture_path(relative) {
                continue;
            }
            let relative = relative.display().to_string();
            let source = crate::doctor_layout::read_text(&path)?;
            let pins = read_pins(filename, &source)
                .with_context(|| format!("could not read Baukit pins in `{relative}`"))?;
            for pin in pins {
                checked += 1;
                if let Some(failure) = local_package_failure(&relative, &pin, expected) {
                    failures.push(failure);
                } else if !pin.matches(expected) {
                    failures.push(format!(
                        "`{relative}`: {} pin `{}` differs from Baukit registry version {expected}",
                        pin.name, pin.version
                    ));
                }
            }
        }
    }
    if failures.len() == initial {
        successes.push(format!(
            "{checked} Baukit registry pins match version {expected}"
        ));
    }
    Ok(())
}

/// Fails `@baukit/*` pins to a packed tarball (`file:...tgz`) or a `link:`, which hold whatever was
/// packed or linked last. A path source may still point `file:` at the checkout's package directories.
pub(super) fn validate_local_package_pins(
    root: &Path,
    expected: &str,
    failures: &mut Vec<String>,
) -> Result<()> {
    for extension in ["json", "yaml"] {
        for path in doctor_layout::product_files(root, extension)? {
            let filename = path.file_name().and_then(|name| name.to_str());
            if !matches!(filename, Some("package.json" | "pnpm-workspace.yaml")) {
                continue;
            }
            let relative = path.strip_prefix(root)?;
            if doctor_layout::is_fixture_path(relative) {
                continue;
            }
            let relative = relative.display().to_string();
            let source = doctor_layout::read_text(&path)?;
            let pins = read_pins(filename, &source)
                .with_context(|| format!("could not read Baukit pins in `{relative}`"))?;
            failures.extend(
                pins.iter()
                    .filter_map(|pin| local_package_failure(&relative, pin, expected)),
            );
        }
    }
    Ok(())
}

const PACKED_EXTENSIONS: [&str; 3] = [".tgz", ".tar.gz", ".tar"];

fn is_local_package(version: &str) -> bool {
    version.starts_with("link:")
        || version.strip_prefix("file:").is_some_and(|target| {
            PACKED_EXTENSIONS
                .iter()
                .any(|extension| target.ends_with(extension))
        })
}

fn local_package_failure(relative: &str, pin: &Pin, expected: &str) -> Option<String> {
    is_local_package(&pin.version).then(|| {
        format!(
            "`{relative}`: {} pin `{}` is a local package; pin the registry version {expected}",
            pin.name, pin.version
        )
    })
}

fn read_pins(filename: Option<&str>, source: &str) -> Result<Vec<Pin>> {
    let mut pins = Vec::new();
    match filename {
        Some("Cargo.toml") => cargo_dependencies(&toml::from_str(source)?, &mut pins),
        Some("Cargo.lock") => {
            let lock: toml::Value = toml::from_str(source)?;
            if let Some(packages) = lock.get("package").and_then(toml::Value::as_array) {
                for package in packages {
                    let Some(name) = package.get("name").and_then(toml::Value::as_str) else {
                        continue;
                    };
                    if name.starts_with("baukit-") {
                        let version = package
                            .get("version")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("<missing version>");
                        pins.push(Pin::new(name, version, PinKind::Resolution));
                    }
                }
            }
        }
        Some("package.json") => npm_dependencies(&serde_json::from_str(source)?, &mut pins),
        Some("pnpm-lock.yaml" | "pnpm-workspace.yaml") => {
            for document in serde_yaml_ng::Deserializer::from_str(source) {
                pnpm_pins(&serde_yaml_ng::Value::deserialize(document)?, &mut pins);
            }
        }
        _ => {}
    }
    Ok(pins)
}

fn cargo_dependencies(value: &toml::Value, pins: &mut Vec<Pin>) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(dependencies) = value.get(section) {
            cargo_dependency_table(dependencies, pins);
        }
    }
    if let Some(dependencies) = value
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
    {
        cargo_dependency_table(dependencies, pins);
    }
    if let Some(targets) = value.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            cargo_dependencies(target, pins);
        }
    }
}

fn cargo_dependency_table(value: &toml::Value, pins: &mut Vec<Pin>) {
    let Some(dependencies) = value.as_table() else {
        return;
    };
    for (alias, dependency) in dependencies {
        let name = dependency
            .get("package")
            .and_then(toml::Value::as_str)
            .unwrap_or(alias);
        if !name.starts_with("baukit-")
            || dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true)
        {
            continue;
        }
        let version = dependency
            .as_str()
            .or_else(|| dependency.get("version").and_then(toml::Value::as_str))
            .unwrap_or("<missing registry version>");
        pins.push(Pin::new(name, version, PinKind::Requirement));
    }
}

fn npm_dependencies(value: &serde_json::Value, pins: &mut Vec<Pin>) {
    for key in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
        "overrides",
        "resolutions",
    ] {
        if let Some(dependencies) = value.get(key) {
            npm_pins(dependencies, pins);
        }
    }
    if let Some(pnpm) = value.get("pnpm") {
        npm_dependencies(pnpm, pins);
    }
}

fn npm_pins(value: &serde_json::Value, pins: &mut Vec<Pin>) {
    let Some(dependencies) = value.as_object() else {
        return;
    };
    for (name, value) in dependencies {
        if let Some(pin) = value.as_str().and_then(npm_alias_pin) {
            pins.push(pin);
            continue;
        }
        if value.is_object() {
            if let Some(version) = value
                .get(".")
                .and_then(serde_json::Value::as_str)
                .filter(|version| name.starts_with("@baukit/") && npm_alias_pin(version).is_none())
            {
                pins.push(Pin::new(name, version, PinKind::Requirement));
            }
            npm_pins(value, pins);
            continue;
        }
        if name.starts_with("@baukit/") {
            pins.push(Pin::new(
                name,
                value.as_str().unwrap_or("<missing registry version>"),
                PinKind::Requirement,
            ));
        }
    }
}

fn npm_alias_pin(value: &str) -> Option<Pin> {
    let (name, version) = value.strip_prefix("npm:")?.rsplit_once('@')?;
    name.starts_with("@baukit/")
        .then(|| Pin::new(name, version, PinKind::Requirement))
}

fn pnpm_resolution_pin(value: &str) -> Option<Pin> {
    let (name, version) = value.strip_prefix("@baukit/")?.split_once('@')?;
    Some(Pin::new(
        &format!("@baukit/{name}"),
        version,
        PinKind::PnpmResolution,
    ))
}

fn pnpm_pins(value: &serde_yaml_ng::Value, pins: &mut Vec<Pin>) {
    let Some(mapping) = value.as_mapping() else {
        return;
    };
    for (key, value) in mapping {
        let Some(key) = key.as_str() else { continue };
        if let Some(pin) = value
            .as_str()
            .and_then(|value| npm_alias_pin(value).or_else(|| pnpm_resolution_pin(value)))
        {
            pins.push(pin);
            continue;
        }
        let name = key.trim_start_matches('/');
        if !name.starts_with("@baukit/") {
            pnpm_pins(value, pins);
            continue;
        }
        if let Some(pin) = pnpm_resolution_pin(name) {
            pins.push(pin);
        } else if let Some(version) = value.as_str() {
            pins.push(Pin::new(name, version, PinKind::PnpmResolution));
        } else {
            for (key, kind) in [
                ("specifier", PinKind::Requirement),
                ("version", PinKind::PnpmResolution),
            ] {
                if let Some(version) = value.get(key).and_then(serde_yaml_ng::Value::as_str) {
                    pins.push(Pin::new(name, version, kind));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command};

    use super::{read_pins, validate_local_package_pins, validate_registry_pins};

    const PNPM_12_LOCK: &str = include_str!("../tests/fixtures/pnpm-12-lock.yaml");

    #[test]
    fn pnpm_census_reads_the_project_after_the_package_manager_document() -> anyhow::Result<()> {
        let pins = read_pins(Some("pnpm-lock.yaml"), PNPM_12_LOCK)?;
        assert_eq!(pins.len(), 4);
        assert!(pins.iter().all(|pin| pin.name == "@baukit/analytics-core"));
        assert!(pins.iter().all(|pin| pin.matches("0.10.3")));
        Ok(())
    }

    #[test]
    fn pnpm_census_still_reads_single_document_lockfiles() -> anyhow::Result<()> {
        let (_, project) = PNPM_12_LOCK.split_once("\n---\n").expect("two documents");
        let pins = read_pins(Some("pnpm-lock.yaml"), project)?;
        assert_eq!(pins.len(), 4);
        assert!(pins.iter().all(|pin| pin.matches("0.10.3")));
        Ok(())
    }

    #[test]
    fn pnpm_census_reports_a_mismatch_in_the_second_document() -> anyhow::Result<()> {
        let source = PNPM_12_LOCK.replacen("specifier: 0.10.3", "specifier: 0.9.0", 1);
        let pins = read_pins(Some("pnpm-lock.yaml"), &source)?;
        let mismatches = pins
            .iter()
            .filter(|pin| !pin.matches("0.10.3"))
            .map(|pin| (pin.name.as_str(), pin.version.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(mismatches, [("@baukit/analytics-core", "0.9.0")]);
        Ok(())
    }

    #[test]
    fn pnpm_census_checks_pins_in_every_document() -> anyhow::Result<()> {
        let source = format!("overrides:\n  '@baukit/events': 0.9.0\n{PNPM_12_LOCK}");
        let pins = read_pins(Some("pnpm-lock.yaml"), &source)?;
        assert_eq!(pins.len(), 5);
        assert_eq!(pins[0].name, "@baukit/events");
        assert!(!pins[0].matches("0.10.3"));
        assert!(pins[1..].iter().all(|pin| pin.matches("0.10.3")));
        Ok(())
    }

    #[test]
    fn pnpm_census_rejects_invalid_later_documents() {
        let source = format!("{PNPM_12_LOCK}---\ninvalid: [\n");
        assert!(read_pins(Some("pnpm-lock.yaml"), &source).is_err());
    }

    #[test]
    fn peer_suffixes_are_only_valid_in_pnpm_resolutions() -> anyhow::Result<()> {
        let npm = read_pins(
            Some("package.json"),
            r#"{"dependencies":{"@baukit/events":"0.10.2(react@19.2.3)"}}"#,
        )?;
        assert_eq!(npm.len(), 1);
        assert!(!npm[0].matches("0.10.2"));

        let pnpm = read_pins(
            Some("pnpm-lock.yaml"),
            "importers:\n  .:\n    dependencies:\n      '@baukit/events':\n        specifier: 0.10.2(react@19.2.3)\n        version: 0.10.2(react@19.2.3)\n",
        )?;
        assert_eq!(pnpm.len(), 2);
        assert!(!pnpm[0].matches("0.10.2"));
        assert!(pnpm[1].matches("0.10.2"));
        Ok(())
    }

    #[test]
    fn cargo_census_checks_aliases_and_target_dependency_tables() -> anyhow::Result<()> {
        let pins = read_pins(
            Some("Cargo.toml"),
            r#"
[package]
name = "fixture"
version = "0.1.0"
[workspace.dependencies]
baukit-core = "0.10.2"
[dependencies]
baukit-core = { workspace = true }
[dev-dependencies]
kit = { package = "baukit-test", version = "=0.10.2" }
[target.'cfg(unix)'.build-dependencies]
baukit-config = { version = "0.9.0" }
serde = "1"
[package.metadata.example.dependencies]
baukit-core = "0.1.0"
"#,
        )?;
        assert_eq!(pins.len(), 3);
        let mismatches = pins
            .iter()
            .filter(|pin| !pin.matches("0.10.2"))
            .map(|pin| (pin.name.as_str(), pin.version.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(mismatches, [("baukit-config", "0.9.0")]);
        Ok(())
    }

    #[test]
    fn npm_census_checks_optional_peer_and_nested_override_pins() -> anyhow::Result<()> {
        let pins = read_pins(
            Some("package.json"),
            r#"{
          "dependencies": {"@baukit/api-runtime": "0.10.2", "react": "19.2.3"},
          "devDependencies": {"@baukit/auth-node": "0.9.0"},
          "optionalDependencies": {"@baukit/analytics-core": "0.10.2"},
          "peerDependencies": {"@baukit/ui-tokens": "0.10.2"},
          "overrides": {"other": {"@baukit/api-runtime": "0.9.0"}},
          "pnpm": {"overrides": {"@baukit/events": "0.10.2"}}
        }"#,
        )?;
        assert_eq!(pins.len(), 6);
        let mismatches = pins
            .iter()
            .filter(|pin| !pin.matches("0.10.2"))
            .map(|pin| pin.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(mismatches, ["@baukit/auth-node", "@baukit/api-runtime"]);
        Ok(())
    }

    #[test]
    fn npm_census_checks_aliases_and_package_override_objects() -> anyhow::Result<()> {
        let source = r#"{
          "dependencies": {"kit": "npm:@baukit/events@0.10.2"},
          "overrides": {
            "@baukit/events": {
              ".": "0.10.2",
              "@baukit/ui-tokens": "0.10.2"
            }
          }
        }"#;
        let pins = read_pins(Some("package.json"), source)?;
        assert_eq!(pins.len(), 3);
        assert!(pins.iter().all(|pin| pin.matches("0.10.2")));
        for (source, count) in [
            (source.replace("\".\": \"0.10.2\",", ""), 2),
            (
                source.replace("\".\": \"0.10.2\"", "\".\": \"npm:@baukit/events@0.10.2\""),
                3,
            ),
        ] {
            let pins = read_pins(Some("package.json"), &source)?;
            assert_eq!(pins.len(), count);
            assert!(pins.iter().all(|pin| pin.matches("0.10.2")));
        }
        let pins = read_pins(Some("package.json"), &source.replace("0.10.2", "0.9.0"))?;
        assert_eq!(pins.len(), 3);
        assert!(pins.iter().all(|pin| !pin.matches("0.10.2")));
        assert_eq!(pins[0].name, "@baukit/events");
        assert_eq!(pins[1].name, "@baukit/events");
        assert_eq!(pins[2].name, "@baukit/ui-tokens");
        Ok(())
    }

    #[test]
    fn pnpm_census_checks_alias_specifiers() -> anyhow::Result<()> {
        let source = "importers:\n  .:\n    dependencies:\n      kit:\n        specifier: npm:@baukit/events@0.10.2\n        version: '@baukit/events@0.10.2'\npackages:\n  '@baukit/events@0.10.2': {}\n";
        let pins = read_pins(Some("pnpm-lock.yaml"), source)?;
        assert_eq!(pins.len(), 3);
        assert!(pins.iter().all(|pin| pin.matches("0.10.2")));
        let pins = read_pins(
            Some("pnpm-lock.yaml"),
            &source.replacen("npm:@baukit/events@0.10.2", "npm:@baukit/events@0.9.0", 1),
        )?;
        assert_eq!(pins.len(), 3);
        assert_eq!(pins[0].name, "@baukit/events");
        assert!(!pins[0].matches("0.10.2"));
        assert!(pins[1].matches("0.10.2"));
        assert!(pins[2].matches("0.10.2"));
        let pins = read_pins(
            Some("pnpm-lock.yaml"),
            &source.replacen(
                "version: '@baukit/events@0.10.2'",
                "version: '@baukit/events@0.9.0'",
                1,
            ),
        )?;
        assert_eq!(pins.len(), 3);
        assert!(pins[0].matches("0.10.2"));
        assert_eq!(pins[1].name, "@baukit/events");
        assert!(!pins[1].matches("0.10.2"));
        assert!(pins[2].matches("0.10.2"));
        Ok(())
    }

    #[test]
    fn registry_pins_skip_an_ignored_untracked_fuzz_lockfile() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let fuzz = root.path().join("backend/fuzz");
        fs::create_dir_all(&fuzz)?;
        fs::write(fuzz.join(".gitignore"), "Cargo.lock\n")?;
        let stale = "[[package]]\nname = \"baukit-core\"\nversion = \"0.9.0\"\n";
        fs::write(fuzz.join("Cargo.lock"), stale)?;
        fs::write(
            root.path().join("backend/Cargo.toml"),
            "[dependencies]\nbaukit-core = \"0.10.2\"\n",
        )?;
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(root.path())
                .status()?
                .success()
        );
        let mut successes = Vec::new();
        let mut failures = Vec::new();
        validate_registry_pins(root.path(), "0.10.2", &mut successes, &mut failures)?;
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(successes, ["1 Baukit registry pins match version 0.10.2"]);

        assert!(
            Command::new("git")
                .args(["add", "--force", "backend/fuzz/Cargo.lock"])
                .current_dir(root.path())
                .status()?
                .success()
        );
        validate_registry_pins(root.path(), "0.10.2", &mut successes, &mut failures)?;
        assert_eq!(
            failures,
            [
                "`backend/fuzz/Cargo.lock`: baukit-core pin `0.9.0` differs from Baukit registry version 0.10.2"
            ]
        );
        Ok(())
    }

    fn local_pin_product() -> anyhow::Result<tempfile::TempDir> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("web"))?;
        fs::write(
            root.path().join("web/package.json"),
            r#"{"dependencies": {"@baukit/events": "link:../../baukit/typescript/packages/events", "@baukit/csp": "file:/baukit/typescript/packages/csp"}}"#,
        )?;
        fs::write(
            root.path().join("web/pnpm-workspace.yaml"),
            "overrides:\n  '@baukit/async': file:/packs/baukit-async-0.41.0.tgz\n",
        )?;
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(root.path())
                .status()?
                .success()
        );
        Ok(root)
    }

    #[test]
    fn packed_and_linked_pins_fail_under_any_source() -> anyhow::Result<()> {
        let root = local_pin_product()?;
        let tarball = "`web/pnpm-workspace.yaml`: @baukit/async pin `file:/packs/baukit-async-0.41.0.tgz` is a local package; pin the registry version 0.41.0";
        let link = "`web/package.json`: @baukit/events pin `link:../../baukit/typescript/packages/events` is a local package; pin the registry version 0.41.0";

        let mut failures = Vec::new();
        validate_local_package_pins(root.path(), "0.41.0", &mut failures)?;
        failures.sort();
        assert_eq!(failures, [link, tarball]);

        let mut successes = Vec::new();
        let mut failures = Vec::new();
        validate_registry_pins(root.path(), "0.41.0", &mut successes, &mut failures)?;
        failures.sort();
        assert_eq!(
            failures,
            [
                "`web/package.json`: @baukit/csp pin `file:/baukit/typescript/packages/csp` differs from Baukit registry version 0.41.0",
                link,
                tarball,
            ]
        );
        Ok(())
    }
}
