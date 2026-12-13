use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context as _, Result, anyhow, ensure};
use tempfile::TempDir;

use super::{
    document::{EncryptionRules, Plaintext, RootKeys},
    ports::{Encryption, History},
    replace::{Replacement, replace_root_key},
    status::{StatusRequest, status},
};
use crate::security_txt::CivilDate;

const FIRST: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const SECOND: &str = "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=";
const THIRD: &str = "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=";
const METADATA: &str =
    "sops:\n    age:\n        - recipient: age1tenant\n    encrypted_regex: ^(data|stringData)$\n";
const MARK: &str = "ENC[";

/// Reverses each value under `stringData`. Not secret, but as unreadable to the code as SOPS output.
#[derive(Default)]
struct FakeSops {
    other_recipient: bool,
    damages_values: bool,
}

fn map_values(text: &str, change: impl Fn(&str) -> String) -> String {
    let mut inside = false;
    let mut mapped = String::new();
    for line in text.lines() {
        if !line.starts_with(' ') {
            inside = line == "stringData:";
        }
        match line.split_once(": ") {
            Some((key, value)) if inside => {
                mapped.push_str(&format!("{key}: \"{}\"\n", change(value.trim_matches('"'))));
            }
            _ => mapped.push_str(&format!("{line}\n")),
        }
    }
    mapped
}

fn reversed(value: &str) -> String {
    value.chars().rev().collect()
}

impl Encryption for FakeSops {
    fn decrypt(&self, ciphertext: &str) -> Result<Plaintext> {
        let text = ciphertext.replace(METADATA, "");
        let open = |value: &str| {
            let sealed = value.trim_start_matches(MARK).trim_end_matches(']');
            reversed(sealed)
        };
        Ok(Plaintext::new(map_values(&text, open)))
    }

    fn encrypt(&self, plaintext: &Plaintext, rules: &EncryptionRules) -> Result<String> {
        ensure!(rules.recipients == ["age1tenant"], "{rules:?}");
        let seal = |value: &str| {
            let damage = if self.damages_values { "x" } else { "" };
            format!("{MARK}{damage}{}]", reversed(value))
        };
        let metadata = if self.other_recipient {
            METADATA.replace("age1tenant", "age1other")
        } else {
            METADATA.to_owned()
        };
        Ok(map_values(plaintext.expose(), seal) + &metadata)
    }
}

#[derive(Default)]
struct FakeHistory {
    deployed: Option<String>,
    since: BTreeMap<String, CivilDate>,
}

impl History for FakeHistory {
    fn base(&self) -> &str {
        "origin/main"
    }

    fn base_version(&self, _file: &Path) -> Result<Option<String>> {
        Ok(self.deployed.clone())
    }

    fn on_base_since(&self, _file: &Path, text: &str) -> Result<Option<CivilDate>> {
        Ok(self.since.get(text).copied())
    }
}

fn file_text(current: &str, previous: &str) -> String {
    format!(
        "kind: Secret\nmetadata:\n    name: app-runtime\nstringData:\n    URL: postgres\n---\n# Root key\nkind: Secret\nmetadata:\n    name: app-data-keys\nstringData:\n    current: {current}\n    previous: {previous}\n"
    )
}

fn encrypted(text: &str) -> Result<String> {
    let rules = EncryptionRules::read(METADATA)?.context("metadata")?;
    FakeSops::default().encrypt(&Plaintext::new(text.to_owned()), &rules)
}

fn opened(directory: &TempDir) -> Result<RootKeys> {
    let text = fs::read_to_string(directory.path().join("secret.enc.yaml"))?;
    RootKeys::find(FakeSops::default().decrypt(&text)?.expose())
}

fn date(text: &str) -> Result<CivilDate> {
    CivilDate::parse(text).ok_or_else(|| anyhow!("date {text}"))
}

/// A checkout whose file and branch hold `text`.
fn deployed(text: &str) -> Result<(TempDir, FakeHistory)> {
    let directory = tempfile::tempdir()?;
    let ciphertext = encrypted(text)?;
    fs::write(directory.path().join("secret.enc.yaml"), &ciphertext)?;
    let history = FakeHistory {
        deployed: Some(ciphertext),
        ..FakeHistory::default()
    };
    Ok((directory, history))
}

fn replace(
    directory: &TempDir,
    key: &str,
    drop_previous: bool,
    sops: &FakeSops,
    history: &FakeHistory,
) -> Result<Vec<String>> {
    let request = Replacement {
        file: &directory.path().join("secret.enc.yaml"),
        new_key: &Plaintext::new(key.to_owned()),
        today: date("2026-12-12")?,
        drop_previous,
    };
    replace_root_key(&request, sops, history)
}

fn failure(result: Result<Vec<String>>) -> Result<String> {
    match result {
        Ok(lines) => Err(anyhow!("expected an error, got {lines:?}")),
        Err(error) => Ok(format!("{error:#}")),
    }
}

#[test]
fn a_new_key_takes_the_place_of_the_current_one() -> Result<()> {
    let (directory, history) = deployed(&file_text(FIRST, FIRST))?;
    let lines = replace(&directory, SECOND, false, &FakeSops::default(), &history)?;
    let keys = opened(&directory)?;
    assert!(keys.current == SECOND && keys.previous == FIRST);
    assert_eq!(keys.current_created.as_deref(), Some("2026-12-12"));
    assert_eq!(keys.previous_created.as_deref(), Some("unknown"));
    let printed = lines.join("\n");
    assert!(
        !printed.contains(SECOND) && !printed.contains(FIRST),
        "{printed}"
    );
    let entries = fs::read_dir(directory.path())?.count();
    assert_eq!(entries, 1);
    Ok(())
}

#[test]
fn a_second_run_before_the_merge_changes_nothing() -> Result<()> {
    let (directory, history) = deployed(&file_text(FIRST, FIRST))?;
    replace(&directory, SECOND, false, &FakeSops::default(), &history)?;
    for drop_previous in [false, true] {
        let lines = replace(
            &directory,
            THIRD,
            drop_previous,
            &FakeSops::default(),
            &history,
        )?;
        assert!(lines.join("\n").contains("Nothing changed"), "{lines:?}");
        let keys = opened(&directory)?;
        assert!(keys.current == SECOND && keys.previous == FIRST);
    }
    Ok(())
}

#[test]
fn a_key_that_was_never_deployed_is_kept() -> Result<()> {
    let (directory, mut history) = deployed(&file_text(FIRST, FIRST))?;
    for on_base in [None, Some(file_text("REPLACE_ME", "REPLACE_ME"))] {
        history.deployed = on_base;
        let lines = replace(&directory, SECOND, false, &FakeSops::default(), &history)?;
        assert!(lines.join("\n").contains("not on origin/main"), "{lines:?}");
        assert!(opened(&directory)?.current == FIRST);
    }
    Ok(())
}

#[test]
fn a_change_of_another_secret_does_not_count_as_a_new_root_key() -> Result<()> {
    let (directory, history) = deployed(&file_text(FIRST, FIRST))?;
    let local = encrypted(&file_text(FIRST, FIRST).replace("postgres", "elsewhere"))?;
    fs::write(directory.path().join("secret.enc.yaml"), local)?;
    replace(&directory, SECOND, false, &FakeSops::default(), &history)?;
    assert!(opened(&directory)?.current == SECOND);
    Ok(())
}

#[test]
fn a_different_previous_key_leaves_only_on_request() -> Result<()> {
    let (directory, history) = deployed(&file_text(SECOND, FIRST))?;
    let refused = replace(&directory, THIRD, false, &FakeSops::default(), &history);
    assert!(failure(refused)?.contains("--drop-previous"));
    assert!(opened(&directory)?.previous == FIRST);
    replace(&directory, THIRD, true, &FakeSops::default(), &history)?;
    let keys = opened(&directory)?;
    assert!(keys.current == THIRD && keys.previous == SECOND);
    Ok(())
}

#[test]
fn a_wrong_result_of_sops_never_replaces_the_file() -> Result<()> {
    let (directory, history) = deployed(&file_text(FIRST, FIRST))?;
    let other_recipient = FakeSops {
        other_recipient: true,
        ..FakeSops::default()
    };
    let damaged = FakeSops {
        damages_values: true,
        ..FakeSops::default()
    };
    for (sops, problem) in [
        (other_recipient, "recipients"),
        (damaged, "does not decrypt"),
    ] {
        let message = failure(replace(&directory, SECOND, false, &sops, &history))?;
        assert!(message.contains(problem), "{message}");
        assert!(opened(&directory)?.current == FIRST);
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn a_file_without_a_usable_root_key_is_refused() -> Result<()> {
    let (directory, history) = deployed(&file_text("REPLACE_ME", "REPLACE_ME"))?;
    let message = failure(replace(
        &directory,
        FIRST,
        false,
        &FakeSops::default(),
        &history,
    ))?;
    assert!(message.contains("32 bytes"), "{message}");
    let path = directory.path().join("secret.enc.yaml");
    fs::write(&path, file_text(FIRST, FIRST))?;
    let message = failure(replace(
        &directory,
        SECOND,
        false,
        &FakeSops::default(),
        &history,
    ))?;
    assert!(message.contains("is not encrypted"), "{message}");
    Ok(())
}

#[test]
fn an_edit_keeps_comments_and_every_other_value() -> Result<()> {
    let text = "# top\nkind: Secret\nmetadata:\n  annotations:\n    team: a\n  name: app-data-keys\nstringData:\n  # ours\n  other: |\n    two\n    lines\n  previous: |\n    old\n  current: 'old'\ntype: Opaque\n";
    let keys = RootKeys::find(text)?;
    let plaintext = Plaintext::new(text.to_owned());
    let key = Plaintext::new(SECOND.to_owned());
    let edited = keys.replaced(&plaintext, &key, date("2026-12-12")?)?;
    let expected = r#"# top
kind: Secret
metadata:
  annotations:
    baukit.dev/previous-root-key-created: "unknown"
    baukit.dev/root-key-created: "2026-12-12"
    team: a
  name: app-data-keys
stringData:
  # ours
  other: |
    two
    lines
  previous: "old"
  current: "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI="
type: Opaque
"#;
    assert_eq!(edited.expose(), expected);
    Ok(())
}

#[test]
fn unknown_sops_settings_are_refused() {
    let text = METADATA.replace(
        "encrypted_regex: ^(data|stringData)$",
        "mac_only_encrypted: true",
    );
    let error = EncryptionRules::read(&text).map_err(|error| error.to_string());
    assert!(
        matches!(&error, Err(message) if message.contains("mac_only_encrypted")),
        "{error:?}"
    );
}

fn status_of(
    directory: &TempDir,
    history: &FakeHistory,
    today: &str,
    backup_retention_days: Option<u32>,
) -> Result<String> {
    let request = StatusRequest {
        file: &directory.path().join("secret.enc.yaml"),
        today: date(today)?,
        backup_retention_days,
    };
    Ok(status(&request, history)?.join("\n"))
}

#[test]
fn the_previous_key_may_go_once_the_last_backup_that_needs_it_expired() -> Result<()> {
    let (directory, mut history) = deployed(&file_text(FIRST, FIRST))?;
    replace(&directory, SECOND, false, &FakeSops::default(), &history)?;
    let unmerged = status_of(&directory, &history, "2026-12-13", Some(30))?;
    assert!(
        unmerged.contains("current: not on origin/main yet"),
        "{unmerged}"
    );
    assert!(unmerged.contains("It must stay"), "{unmerged}");

    let text = fs::read_to_string(directory.path().join("secret.enc.yaml"))?;
    let current = RootKeys::find(&text)?.current;
    history.since.insert(current, date("2026-12-20")?);
    history.deployed = Some(text);
    let unknown = status_of(&directory, &history, "2027-06-01", None)?;
    assert!(
        unknown.contains("up to 2026-12-21 has expired; pass --backup-retention-days"),
        "{unknown}"
    );
    let early = status_of(&directory, &history, "2027-01-19", Some(30))?;
    assert!(early.contains("must stay until 2027-01-20"), "{early}");
    let due = status_of(&directory, &history, "2027-01-20", Some(30))?;
    assert!(due.contains("It may go"), "{due}");
    assert!(due.contains("created 2026-12-12, 39 days ago"), "{due}");
    assert!(!due.contains(MARK), "{due}");
    Ok(())
}

#[test]
fn a_root_key_older_than_a_year_is_due() -> Result<()> {
    let (directory, mut history) = deployed(&file_text(FIRST, FIRST))?;
    let text = fs::read_to_string(directory.path().join("secret.enc.yaml"))?;
    history
        .since
        .insert(RootKeys::find(&text)?.current, date("2026-01-01")?);
    let young = status_of(&directory, &history, "2027-01-01", None)?;
    assert!(young.contains("at least 365 days old"), "{young}");
    assert!(!young.contains("Replace it"), "{young}");
    let old = status_of(&directory, &history, "2027-01-02", None)?;
    assert!(old.contains("Replace it"), "{old}");
    Ok(())
}
